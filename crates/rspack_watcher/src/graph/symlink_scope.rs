use std::collections::VecDeque;

use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap};
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::current_time,
};
use slotmap::SecondaryMap;

use super::{
  dir_node::ChildDirState,
  engine::WatcherEngine,
  types::{DirId, FileLink, ScopeId, SubConsumer, SubId},
};
use crate::{
  link_resolver::strip_windows_verbatim,
  paths::{normalize_dir_path, os_dir_path},
  scan::{ContextLink, ScanMode, resolve_context_link},
  time::{FileRecord, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_to_millis},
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
  pub(crate) fn resolve_unignored_context_dir_symlink(
    &self,
    parent: DirId,
    entry_path: &InternedPath,
  ) -> Option<InternedPath> {
    let entry_os = os_dir_path(entry_path);
    if !std::fs::symlink_metadata(entry_os.as_ref()).is_ok_and(|meta| meta.file_type().is_symlink())
    {
      return None;
    }
    let real_dir = self
      .dirs
      .get(parent)
      .and_then(|p| std::fs::canonicalize(os_dir_path(&p.path).as_ref()).ok())
      .map(|p| strip_windows_verbatim(p.assert_utf8()))?;
    let ContextLink::Directory(target, _) =
      resolve_context_link(entry_os.as_ref(), entry_path, real_dir.as_path())?
    else {
      return None;
    };
    (self.ignored.is_ignored_sync(target.as_str()) == Some(false)).then_some(target)
  }

  /// Aligns with Watchpack's `followKnownSymlinks`: when an already-scanned directory
  /// upgrades from file-only watching to nested directory watching, promote pre-existing
  /// symlinks silently (`appeared: false`) instead of treating them as newly appeared.
  #[inline(never)]
  pub(crate) fn follow_known_symlinks(&mut self, dir_id: DirId) {
    let Some((dir_path, descends, candidates)) = self.dirs.get(dir_id).map(|dw| {
      let candidates: Vec<InternedPath> = dw
        .files
        .iter()
        .filter(|(_, rec)| rec.time.is_some())
        .map(|(p, _)| p.clone())
        .collect();
      (dw.path.clone(), dw.descends(), candidates)
    }) else {
      return;
    };
    if !descends || candidates.is_empty() {
      return;
    }

    if self.ignored.is_async() {
      if let Some(dw) = self.dirs.get_mut(dir_id) {
        for path in candidates {
          if std::fs::symlink_metadata(os_dir_path(&path).as_ref())
            .is_ok_and(|meta| meta.file_type().is_symlink())
          {
            dw.promoting_nested_symlinks
              .insert(normalize_dir_path(&path));
          }
        }
      }
      return;
    }

    let Ok(real_dir) = std::fs::canonicalize(os_dir_path(&dir_path).as_ref()) else {
      return;
    };
    let real_dir = strip_windows_verbatim(real_dir.assert_utf8());

    for entry_path in candidates {
      let entry_os = os_dir_path(&entry_path);
      if !std::fs::symlink_metadata(entry_os.as_ref())
        .is_ok_and(|meta| meta.file_type().is_symlink())
      {
        continue;
      }
      match resolve_context_link(entry_os.as_ref(), &entry_path, real_dir.as_path()) {
        Some(ContextLink::Directory(target, meta)) => {
          if self.ignored.is_ignored_sync(target.as_str()) != Some(false) {
            continue;
          }
          let norm = normalize_dir_path(&entry_path);
          let mtime = meta.modified().ok();
          if let Some(m) = mtime {
            mtime_accuracy(m);
          }
          let birthtime = meta
            .created()
            .or_else(|_| meta.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
          let safe_time = current_time()
            .min(mtime_to_millis(birthtime))
            .saturating_add(fs_accuracy());
          if let Some(dw) = self.dirs.get_mut(dir_id) {
            if dw.directories.contains_key(&norm) {
              continue;
            }
            if dw.entry_subs.contains_key(&norm) {
              let rec = dw.files.entry(norm.clone()).or_default();
              rec.time = None;
              rec.reported = ReportedBaseline::Directory(mtime);
            } else {
              dw.clear_file(&norm, FileRecord::clear_present);
            }
            dw.removed_times.remove(&norm);
            dw.directories.insert(
              norm.clone(),
              ChildDirState::KnownOnly {
                real_path: Some(target.clone()),
              },
            );
            dw.directory_safe_times.insert(norm.clone(), safe_time);
          }
          self.attach_nested_child(dir_id, norm, Some(target), false);
        }
        Some(ContextLink::File(FileLink::Resolved(target))) => {
          let link = if self.ignored.is_ignored_sync(target.as_str()) == Some(true) {
            FileLink::Ignored(target)
          } else {
            FileLink::Resolved(target)
          };
          self.update_symlink_file_target(dir_id, entry_path, Some(link));
        }
        Some(ContextLink::File(FileLink::Ignored(target))) => {
          self.update_symlink_file_target(dir_id, entry_path, Some(FileLink::Ignored(target)));
        }
        None => {}
      }
    }
  }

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

  fn nested_parent(&self, dir: DirId) -> Option<DirId> {
    self.dirs[dir].self_subs.iter().find_map(|&id| {
      let sub = self.subs.get(id)?;
      if let SubConsumer::NestedChild { parent_dir, .. } = sub.consumer
        && sub.is_active()
        && self.dirs.get(parent_dir).is_some_and(|p| p.nested_watching)
      {
        Some(parent_dir)
      } else {
        None
      }
    })
  }

  /// Group explicit contexts under their nearest explicitly watched ancestor.
  fn context_children(&self) -> FxHashMap<DirId, Vec<DirId>> {
    let mut children = FxHashMap::<DirId, Vec<DirId>>::default();
    for (dir, node) in &self.dirs {
      if !node.has_external_sub(&self.subs) {
        continue;
      }
      let mut current = dir;
      while let Some(parent) = self.nested_parent(current) {
        if self.dirs[parent].has_external_sub(&self.subs) {
          children.entry(parent).or_default().push(dir);
          break;
        }
        current = parent;
      }
    }
    children
  }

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

    // A nested edit reaches ancestors, but cannot reach a sibling context.
    let children = self.context_children();
    let independent: FxHashSet<DirId> = children
      .values()
      .filter(|siblings| siblings.len() > 1)
      .flatten()
      .copied()
      .collect();
    let mut root_of: SecondaryMap<DirId, DirId> = SecondaryMap::new();
    for (dir_id, dw) in &self.dirs {
      if !dw.nested_watching {
        continue;
      }
      let mut cur = dir_id;
      while !independent.contains(&cur)
        && let Some(parent_id) = self.nested_parent(cur)
      {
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
      // Within a single chain, claim from the deepest explicit context first:
      // its aliases can notify every ancestor, whereas the reverse is not true.
      let mut contexts = vec![root_id];
      let mut current = root_id;
      while let Some([child]) = children.get(&current).map(Vec::as_slice) {
        contexts.push(*child);
        current = *child;
      }
      let mut queue = VecDeque::new();
      let mut to_close: Vec<SubId> = Vec::new();
      let mut to_promote: Vec<(DirId, InternedPath, InternedPath)> = Vec::new();
      let mut to_rescan_async: FxHashSet<DirId> = FxHashSet::default();

      while let Some(dir_id) = queue.pop_front().or_else(|| contexts.pop()) {
        if root_of.get(dir_id) != Some(&root_id)
          || self
            .dirs
            .get(dir_id)
            .is_none_or(|dw| dw.scope == Some(new_sid))
        {
          continue;
        }
        self.assign_dir_scope(dir_id, new_sid);
        let (descends, entries) = {
          let dw = &self.dirs[dir_id];
          let entries: Vec<(InternedPath, ChildDirState)> = dw
            .directories
            .iter()
            .map(|(p, s)| (p.clone(), s.clone()))
            .collect();
          (dw.descends(), entries)
        };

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
                  dw.directories.insert(
                    entry_path.clone(),
                    ChildDirState::KnownOnly {
                      real_path: Some(real_path),
                    },
                  );
                }
                to_close.push(sub);
                self.record_unfollowed_dir_symlink(dir_id, &entry_path, false);
              }
            },
            ChildDirState::KnownOnly { .. } if descends => {
              if self.ignored.is_async() {
                if std::fs::symlink_metadata(os_dir_path(&entry_path).as_ref())
                  .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                  to_rescan_async.insert(dir_id);
                }
              } else if let Some(real_path) =
                self.resolve_unignored_context_dir_symlink(dir_id, &entry_path)
              {
                to_promote.push((dir_id, entry_path, real_path));
              }
            }
            ChildDirState::KnownOnly { .. } => {}
          }
        }
      }

      self.close_subs(to_close);
      for (parent_id, entry_path, real_path) in to_promote {
        self.attach_nested_child(parent_id, entry_path, Some(real_path), false);
      }
      for dir_id in to_rescan_async {
        self.schedule_scan(dir_id, ScanMode::Incremental);
      }
    }
  }
}
