use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::WatcherManager;
use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  paths::{LogicalPath, TargetPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
};

pub(crate) struct DemoteLink {
  parent: InternedPath,
  child: InternedPath,
  birthtime: SystemTime,
}

pub(crate) struct DemoteCandidate {
  pub(crate) norm: InternedPath,
  pub(crate) has_parent_context: bool,
}

pub(crate) enum PruneDirStep {
  Done(Option<InternedPath>),
  NeedsDemote(DemoteCandidate),
}

pub(crate) enum DemoteOutcome {
  Demote { chain: Vec<DemoteLink> },
  Remove { norm: InternedPath },
  Unsubscribe { norm: InternedPath },
}

fn probe_demotable_dir(path: &InternedPath, follow_symlinks: bool) -> Option<SystemTime> {
  let os_path = os_dir_path(path);
  let meta = std::fs::symlink_metadata(&*os_path).ok()?;
  let is_dir = if meta.file_type().is_symlink() {
    follow_symlinks && os_path.is_dir()
  } else {
    meta.is_dir()
  };
  if !is_dir {
    return None;
  }
  Some(
    meta
      .created()
      .ok()
      .or_else(|| meta.modified().ok())
      .unwrap_or(SystemTime::UNIX_EPOCH),
  )
}

impl WatcherManager {
  fn mutate_and_reset_if_unowned(
    &self,
    norm: &InternedPath,
    mut mutate: impl FnMut(&mut DirectoryWatcher),
  ) -> bool {
    let mut detach_parent = false;
    self.mutate_and_prune(norm, &mut |dw| {
      mutate(dw);
      if let Some(reset) = dw.reset_if_unowned() {
        detach_parent = reset.detach_parent;
        true
      } else {
        false
      }
    });
    detach_parent
  }

  pub(crate) fn remove_file_subscription(
    &self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
  ) {
    if let Some(dir) = owner_path(target.as_interned())
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.entry_subscribers_mut()
        .remove(target, kind, logical_path);
    }
  }

  pub(crate) fn prune_file_record(&self, target: &TargetPath, removed_kind: WatcherSubKind) {
    let path = target.as_interned();
    let Some(dir) = owner_path(path) else {
      return;
    };
    let below_context = removed_kind.is_file_level()
      && path.ancestors().skip(1).any(|ancestor| {
        self
          .directories
          .get(&normalize_dir_path(&InternedPath::from(ancestor)))
          .is_some_and(|dw| dw.has_explicit_directory_sub())
      });
    let detach_parent = self.mutate_and_reset_if_unowned(&dir, |dw| {
      if removed_kind.is_file_level()
        && !dw.entry_subscribers().has_file(target)
        && dw.entry_subscribers().has_missing(target)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.unreadable_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn remove_directory_subscription(
    &self,
    target_dir: TargetRef<'_>,
    logical_dir: &LogicalPath,
  ) {
    let norm = normalize_dir_path(target_dir.as_interned());
    if let Some(mut dw) = self.directories.get_mut(&norm) {
      dw.dir_subscribers_mut().remove(logical_dir);
    }
  }

  async fn collect_demote_chain(
    &self,
    norm: &InternedPath,
    has_parent_context: bool,
  ) -> Option<Vec<DemoteLink>> {
    let mut chain = Vec::new();
    let mut current = norm.clone();
    loop {
      let parent = owner_path(&current)?;
      let parent_active = self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.is_active_directory());
      let skip_ignore_check = has_parent_context && parent_active && current == *norm;
      if !skip_ignore_check && self.is_ignored_path(current.as_ref()).await {
        return None;
      }
      let probe_path = current.clone();
      let follow_symlinks = self.follow_symlinks;
      let birthtime =
        tokio::task::spawn_blocking(move || probe_demotable_dir(&probe_path, follow_symlinks))
          .await
          .ok()??;
      chain.push(DemoteLink {
        parent: parent.clone(),
        child: current,
        birthtime,
      });
      if parent_active {
        return Some(chain);
      }
      current = parent;
    }
  }

  /// Prune an unwatched explicit directory synchronously when possible, or return
  /// a `DemoteCandidate` to probe off-actor when an active ancestor exists.
  pub(crate) fn start_prune_directory(
    &self,
    target_dir: &TargetPath,
    defer_prune: bool,
  ) -> PruneDirStep {
    let norm = normalize_dir_path(target_dir.as_interned());
    let Some((detach_parent, has_parent_context)) =
      self.directories.get_mut(&norm).and_then(|mut dw| {
        if dw.has_explicit_directory_sub() {
          return None;
        }
        self.absent_dws.remove(&norm);
        self.unreadable_dws.remove(&norm);
        Some((dw.take_watching_parent(), dw.parent_context.is_some()))
      })
    else {
      return PruneDirStep::Done(None);
    };
    if detach_parent {
      self.detach_parent_watch(&norm);
    }

    let has_active_ancestor = has_parent_context
      || norm.ancestors().skip(1).any(|ancestor| {
        self
          .get(&InternedPath::from(ancestor))
          .is_some_and(|dw| dw.is_active_directory())
      });
    if has_active_ancestor {
      return PruneDirStep::NeedsDemote(DemoteCandidate {
        norm,
        has_parent_context,
      });
    }

    let mut removed_subdirs = Vec::new();
    let mut deferred = None;
    self.mutate_and_prune(&norm, &mut |dw| {
      if dw.is_active_directory() {
        return false;
      }
      dw.disable_nested_watching();
      dw.scan_mut().cancel();
      removed_subdirs = dw.nested_child_dirs();
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && dw.has_observed_activity() {
        deferred = Some(norm.clone());
        return false;
      }
      dw.reset_if_unowned().is_some()
    });
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    PruneDirStep::Done(deferred)
  }

  pub(crate) async fn probe_demote_candidate(&self, candidate: DemoteCandidate) -> DemoteOutcome {
    if let Some(chain) = self
      .collect_demote_chain(&candidate.norm, candidate.has_parent_context)
      .await
    {
      return DemoteOutcome::Demote { chain };
    }
    let check_path = candidate.norm.clone();
    let missing = tokio::task::spawn_blocking(move || {
      std::fs::symlink_metadata(os_dir_path(&check_path).as_ref()).is_err()
    })
    .await
    .unwrap_or(false);
    if missing {
      DemoteOutcome::Remove {
        norm: candidate.norm,
      }
    } else {
      DemoteOutcome::Unsubscribe {
        norm: candidate.norm,
      }
    }
  }

  pub(crate) fn finish_prune_directory(&self, outcome: DemoteOutcome) {
    match outcome {
      DemoteOutcome::Demote { chain } => {
        for link in chain.into_iter().rev() {
          self
            .watcher_mut(&link.parent)
            .set_directory(&link.child, link.birthtime, None, true);
          self
            .watcher_mut(&link.child)
            .attach_parent_context(link.parent);
        }
      }
      DemoteOutcome::Remove { norm } => {
        self.handle_directory_removed(&norm);
      }
      DemoteOutcome::Unsubscribe { norm } => {
        if let Some(parent) = owner_path(&norm) {
          self.update_watcher(&parent, |dw| {
            dw.remove_subdir(&norm);
          });
        }
        self.unsubscribe_parents(vec![norm]);
      }
    }
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let detach_parent = self.mutate_and_reset_if_unowned(&norm, |_| {});
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let mut owned_current: Option<InternedPath> = None;
    loop {
      let current = owned_current.as_ref().unwrap_or(child);
      let Some(parent) = owner_path(current) else {
        break;
      };
      let parent_detach = self.mutate_and_reset_if_unowned(&parent, |dw| {
        dw.detach_parent_watch_target(current);
      });
      if !parent_detach {
        break;
      }
      owned_current = Some(parent);
    }
  }

  pub(crate) fn unsubscribe_parents(&self, initial_dirs: Vec<InternedPath>) {
    let mut stack = initial_dirs;
    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.clear_parent_context();
        if !dw.has_explicit_directory_sub() {
          dw.disable_nested_watching();
          dw.scan_mut().cancel();
          detach_parent = dw.take_watching_parent();
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          dw.reset_if_unowned().is_some()
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) {
    self.clear_directory_tree(root, true);
  }

  pub(crate) fn handle_directory_not_dir(&self, root: &InternedPath) {
    self.clear_directory_tree(root, false);
  }

  pub(crate) fn clear_removed_subdirs(&self, subdirs: Vec<InternedPath>) {
    self.clear_directory_subtree_stack(subdirs);
  }

  fn clear_directory_tree(&self, root: &InternedPath, clear_parent_file: bool) {
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = owner_path(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if clear_parent_file {
          dw.set_missing(&root_norm, true);
        } else {
          dw.remove_subdir(&root_norm);
        }
      });
    }

    self.clear_directory_subtree_stack(vec![root_norm]);
  }

  fn clear_directory_subtree_stack(&self, mut stack: Vec<InternedPath>) {
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        dw.clear_parent_context();
        self.unreadable_dws.remove(&dir);
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          detach_parent = dw.take_watching_parent();
          !dw.has_any_owner()
        }
      });
      if detach_parent {
        self.detach_parent_watch(&dir);
      }
    }
  }
}
