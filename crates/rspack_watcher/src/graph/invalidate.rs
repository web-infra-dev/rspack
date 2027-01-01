use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_attach::probe_dir_metadata,
  dir_node::{ChildDirState, DirNode},
  engine::WatcherEngine,
  types::{
    ChangeKind, DirEffect, DirEvent, DirId, EntryStatOutcome, LiveStatFlags, PresentEntry,
    SubConsumer,
  },
};
use crate::{FsEventKind, scan::ScanMode};

impl WatcherEngine {
  /// The parent's lstat also describes the directory itself for an ordinary path.
  /// A symlink or an alias needs its own lookup with the correct follow policy.
  pub(super) fn share_directory_stat(
    &mut self,
    path: &InternedPath,
    kind: FsEventKind,
    parents: &[DirId],
    affected: &[DirId],
  ) -> bool {
    let [parent] = parents else { return false };
    let Some(&child) = self.dir_by_path.get(path) else {
      return false;
    };
    if !affected.contains(&child)
      || DirNode::owner_path(path).as_ref() != self.dirs.get(*parent).map(|p| &p.path)
      || affected.iter().any(|id| {
        self
          .dirs
          .get(*id)
          .is_some_and(|d| !d.path.as_path().starts_with(path.as_path()) || d.is_symlink_dir)
      })
    {
      return false;
    }
    self.request_stat(
      *parent,
      path.clone(),
      LiveStatFlags {
        appeared: kind == FsEventKind::Create,
        explicit_remove: kind == FsEventKind::Remove,
        ..Default::default()
      },
      Some(affected.into()),
    );
    true
  }

  pub(super) fn apply_directory_stat(
    &mut self,
    path: &InternedPath,
    outcome: &EntryStatOutcome,
    affected: Box<[DirId]>,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> bool {
    match outcome {
      EntryStatOutcome::Missing { dir_missing: false }
      | EntryStatOutcome::Present(PresentEntry::File { .. }) => {
        let targets = affected
          .iter()
          .filter_map(|&id| self.dirs.get(id).map(|d| (d.path.as_str().len(), id)))
          .collect();
        // Apply all local changes before installing parent guards. Otherwise
        // they would immediately re-check the stale parent snapshots.
        self.collect_directory_removals(targets, true, events, effects);
      }
      EntryStatOutcome::Present(PresentEntry::Directory { .. }) => {
        for &id in &affected {
          let Some(dw) = self.dirs.get(id) else {
            continue;
          };
          if dw.path == *path {
            self.restart_directory(id, true);
          } else if !self.has_nested_parent(id) {
            // There may be no watched intermediate directories.
            self.recheck_directory(id);
          }
        }
      }
      _ => {
        for id in affected {
          self.recheck_directory(id);
        }
        return false;
      }
    }
    true
  }

  fn has_nested_parent(&self, dir: DirId) -> bool {
    self.dirs[dir].self_subs.iter().any(|sub| {
      self
        .subs
        .get(*sub)
        .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::NestedChild { .. }))
    })
  }

  pub(super) fn recheck_directory(&mut self, id: DirId) {
    let Some(dw) = self.dirs.get(id) else { return };
    let path = dw.path.clone();
    match probe_dir_metadata(&path) {
      Ok(Some(_)) => self.restart_directory(id, true),
      Ok(None) => self.sweep_missing_ancestors(&path),
      Err(_) => self.schedule_scan(id, ScanMode::Incremental),
    }
  }

  pub(super) fn restart_directory(&mut self, id: DirId, notify: bool) {
    let Some(dw) = self.dirs.get_mut(id) else {
      return;
    };
    if !dw.exists {
      self.recover_directory(id, current_time());
      return;
    }
    let path = dw.path.clone();
    if let Some(old) = dw.os_watch.take() {
      self.event_source.release(old);
    }
    self.event_source.invalidate_watch_path(&path);
    dw.os_watch = Some(self.event_source.acquire(id, path.clone()));
    for rec in dw.files.values_mut() {
      rec.reported = crate::time::ReportedBaseline::Unknown;
    }
    dw.replaced_on_disk = true;
    if notify && dw.has_external_sub(&self.subs) {
      self.dispatch_queue.push_back(DirEvent::DirChanged {
        dir: id,
        item: path,
        safe_time: current_time(),
        initial: false,
        kind: ChangeKind::Change,
      });
    }
    self.schedule_scan(id, ScanMode::Incremental);
  }

  // Follow only the existing nested subscriptions. Repeated prefix sweeps
  // would walk the entire arena for every missing sibling in one scan.
  pub(super) fn remove_nested_tree(&mut self, root: DirId) {
    let mut stack = vec![root];
    let mut targets = Vec::new();
    while let Some(id) = stack.pop() {
      let Some(dw) = self.dirs.get(id) else {
        continue;
      };
      targets.push((dw.path.as_str().len(), id));
      for state in dw.directories.values() {
        if let ChildDirState::Nested { sub, .. } = state
          && let Some(edge) = self.subs.get(*sub)
          && edge.is_active()
        {
          stack.push(edge.dir);
        }
      }
    }
    self.remove_directories(targets, true);
  }
}
