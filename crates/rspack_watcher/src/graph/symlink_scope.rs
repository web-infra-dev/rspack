use std::collections::VecDeque;

use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};
use slotmap::SecondaryMap;

use super::{
  dir_node::ChildDirState,
  engine::WatcherEngine,
  types::{DirId, ScopeId, SubConsumer, SubId},
};
use crate::{
  link_resolver::strip_windows_verbatim,
  paths::os_dir_path,
  scan::{ContextLink, resolve_context_link},
};

pub(crate) enum ClaimOutcome {
  Claimed,
  Waiting,
}

#[derive(Default)]
struct TargetClaim {
  owner: Option<(DirId, InternedPath)>,
  waiting: Vec<(DirId, InternedPath)>,
}

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  pub(crate) refs: usize,
  targets: InternedPathMap<TargetClaim>,
}

impl SymlinkScope {
  pub(crate) fn claim_target(
    &mut self,
    parent_dir: DirId,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    self.targets.retain(|target, claim| {
      if target != real_path {
        claim
          .waiting
          .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
      }
      claim.owner.is_some() || !claim.waiting.is_empty()
    });
    let claim = self.targets.entry(real_path.clone()).or_default();
    if let Some((owner_dir, owner_entry)) = &claim.owner
      && (*owner_dir != parent_dir || owner_entry != entry_path)
    {
      if !claim
        .waiting
        .iter()
        .any(|(d, p)| *d == parent_dir && p == entry_path)
      {
        claim.waiting.push((parent_dir, entry_path.clone()));
      }
      return ClaimOutcome::Waiting;
    }

    claim
      .waiting
      .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
    claim.owner = Some((parent_dir, entry_path.clone()));
    ClaimOutcome::Claimed
  }

  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: DirId,
    entry_path: &InternedPath,
  ) -> bool {
    let Some(claim) = self.targets.get_mut(real_path) else {
      return false;
    };
    let owned_by_caller = claim
      .owner
      .as_ref()
      .is_some_and(|(d, p)| *d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return false;
    }
    claim.owner = None;
    if claim.waiting.is_empty() {
      self.targets.remove(real_path);
    }
    true
  }

  pub(crate) fn pop_waiting(&mut self, real_path: &InternedPath) -> Option<(DirId, InternedPath)> {
    let claim = self.targets.get_mut(real_path)?;
    if claim.waiting.is_empty() {
      if claim.owner.is_none() {
        self.targets.remove(real_path);
      }
      return None;
    }
    let next = claim.waiting.remove(0);
    if claim.owner.is_none() && claim.waiting.is_empty() {
      self.targets.remove(real_path);
    }
    Some(next)
  }

  pub(crate) fn has_owner(&self, real_path: &InternedPath) -> bool {
    self
      .targets
      .get(real_path)
      .is_some_and(|claim| claim.owner.is_some())
  }

  pub(crate) fn forget_waiting(&mut self, dir: DirId, entry_path: Option<&InternedPath>) {
    self.targets.retain(|_, claim| {
      claim
        .waiting
        .retain(|(d, p)| !(*d == dir && entry_path.is_none_or(|entry| p == entry)));
      claim.owner.is_some() || !claim.waiting.is_empty()
    });
  }
}

/// Returns `true` when `candidate_ancestor` is equal to or an ancestor of `descendant`.
pub(crate) fn is_same_or_ancestor(
  candidate_ancestor: &InternedPath,
  descendant: &InternedPath,
) -> bool {
  descendant
    .as_path()
    .starts_with(candidate_ancestor.as_path())
}

impl WatcherEngine {
  fn detach_dir_scope(&mut self, dir_id: DirId) {
    let Some(old_sid) = self.dirs.get_mut(dir_id).and_then(|dw| dw.scope.take()) else {
      return;
    };
    if let Some(scope) = self.scopes.get_mut(old_sid) {
      scope.forget_waiting(dir_id, None);
      scope.refs = scope.refs.saturating_sub(1);
      if scope.refs == 0 {
        self.scopes.remove(old_sid);
      }
    }
  }

  /// Ensures every `nested_watching` `DirNode` tree rooted at a top-level watched
  /// directory owns a single, unshared `SymlinkScope` after watch-tree merges or splits.
  #[inline(never)]
  pub(crate) fn reconcile_symlink_scopes(&mut self) {
    if !self.follow_symlinks || self.scopes.is_empty() {
      return;
    }

    let non_nested_with_scope: Vec<DirId> = self
      .dirs
      .iter()
      .filter(|(_, dw)| !dw.nested_watching && dw.scope.is_some())
      .map(|(id, _)| id)
      .collect();
    for dir_id in non_nested_with_scope {
      self.detach_dir_scope(dir_id);
    }
    if self.scopes.is_empty() {
      return;
    }

    let mut root_of: SecondaryMap<DirId, DirId> = SecondaryMap::new();
    for (dir_id, dw) in &self.dirs {
      if !dw.nested_watching {
        continue;
      }
      let mut cur = dir_id;
      while let Some(parent_id) = self.dirs[cur].self_subs.iter().find_map(|&sub_id| {
        let sub = self.subs.get(sub_id)?;
        if !sub.is_active() {
          return None;
        }
        match sub.consumer {
          SubConsumer::NestedChild { parent_dir, .. }
            if self.dirs.get(parent_dir).is_some_and(|p| p.nested_watching) =>
          {
            Some(parent_dir)
          }
          _ => None,
        }
      }) {
        if let Some(&cached) = root_of.get(parent_id) {
          cur = cached;
          break;
        }
        cur = parent_id;
      }
      root_of.insert(dir_id, cur);
    }

    let mut root_first_scope: SecondaryMap<DirId, Option<ScopeId>> = SecondaryMap::new();
    let mut scope_owner_root: FxHashMap<ScopeId, DirId> = FxHashMap::default();
    let mut affected_roots: FxHashSet<DirId> = FxHashSet::default();

    for (dir_id, &root_id) in &root_of {
      let dir_scope = self.dirs[dir_id].scope;
      if let Some(&prev_scope) = root_first_scope.get(root_id) {
        if prev_scope != dir_scope {
          affected_roots.insert(root_id);
        }
      } else {
        root_first_scope.insert(root_id, dir_scope);
      }
      if let Some(sid) = dir_scope {
        let owner = *scope_owner_root.entry(sid).or_insert(root_id);
        if owner != root_id {
          affected_roots.insert(owner);
          affected_roots.insert(root_id);
        }
      }
    }

    if affected_roots.is_empty() {
      return;
    }

    let dirs_to_detach: Vec<DirId> = root_of
      .iter()
      .filter(|(_, root_id)| affected_roots.contains(root_id))
      .map(|(dir_id, _)| dir_id)
      .collect();
    for dir_id in dirs_to_detach {
      self.detach_dir_scope(dir_id);
    }

    for root_id in affected_roots {
      if !self.dirs.contains_key(root_id) {
        continue;
      }
      let new_sid = self.scopes.insert(SymlinkScope::default());
      let mut queue = VecDeque::from([root_id]);
      let mut to_close: Vec<SubId> = Vec::new();
      let mut to_promote: Vec<(DirId, InternedPath, InternedPath)> = Vec::new();

      while let Some(dir_id) = queue.pop_front() {
        if !self.dirs.contains_key(dir_id) {
          continue;
        }
        self.assign_dir_scope(dir_id, new_sid);
        let (dir_path, descends, entries) = {
          let dw = &self.dirs[dir_id];
          let entries: Vec<(InternedPath, ChildDirState)> = dw
            .directories
            .iter()
            .map(|(p, s)| (p.clone(), s.clone()))
            .collect();
          (dw.path.clone(), dw.descends(), entries)
        };

        let mut dir_real: Option<Option<rspack_paths::Utf8PathBuf>> = None;
        for (entry_path, state) in entries {
          match state {
            ChildDirState::Nested {
              sub,
              followed_real_path: None,
            } => {
              if let Some(sub_rec) = self.subs.get(sub)
                && sub_rec.is_active()
              {
                queue.push_back(sub_rec.dir);
              }
            }
            ChildDirState::Nested {
              sub,
              followed_real_path: Some(real_path),
            } => match self.scopes[new_sid].claim_target(dir_id, &entry_path, &real_path) {
              ClaimOutcome::Claimed => {
                if let Some(sub_rec) = self.subs.get(sub)
                  && sub_rec.is_active()
                {
                  queue.push_back(sub_rec.dir);
                }
              }
              ClaimOutcome::Waiting => {
                if let Some(dw) = self.dirs.get_mut(dir_id) {
                  dw.directories
                    .insert(entry_path.clone(), ChildDirState::KnownOnly);
                }
                to_close.push(sub);
                self.record_unfollowed_dir_symlink(dir_id, &entry_path, false);
              }
            },
            ChildDirState::KnownOnly if descends => {
              let real_dir = dir_real.get_or_insert_with(|| {
                std::fs::canonicalize(os_dir_path(&dir_path).as_ref())
                  .ok()
                  .map(|p| strip_windows_verbatim(p.assert_utf8()))
              });
              if let Some(real_dir) = real_dir.as_ref() {
                let entry_os = os_dir_path(&entry_path);
                if std::fs::symlink_metadata(entry_os.as_ref())
                  .is_ok_and(|meta| meta.file_type().is_symlink())
                  && let Some(ContextLink::Directory(real_path, _)) =
                    resolve_context_link(entry_os.as_ref(), &entry_path, real_dir.as_path())
                {
                  to_promote.push((dir_id, entry_path, real_path));
                }
              }
            }
            ChildDirState::KnownOnly => {}
          }
        }
      }

      self.close_subs(to_close);
      for (parent_id, entry_path, real_path) in to_promote {
        self.attach_nested_child(parent_id, entry_path, Some(real_path), false);
      }
    }
  }
}
