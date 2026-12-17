use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;

use super::{
  dir_node::{DirNode, FileLinkTarget, SymlinkFileBinding},
  types::{ChangeKind, DirEffect, DirEvent, SymlinkResolution},
};
use crate::{
  paths::normalize_dir_path,
  time::{FileRecord, FileTime},
};

impl DirNode {
  /// Applies a change or removal forwarded across a `SymlinkFileTarget` edge.
  pub(crate) fn apply_symlink_target_event(
    &mut self,
    link_path: &InternedPath,
    mtime: Option<SystemTime>,
    events: &mut Vec<DirEvent>,
  ) {
    let Some(binding) = self.symlink_file_targets.get_mut(link_path) else {
      return;
    };
    if binding.target.watched_path().is_none() {
      return;
    }
    let missing = mtime.is_none();
    if missing != binding.target_missing {
      let Some(time) = mtime.or_else(|| self.files.get(link_path)?.time.map(|t| t.mtime)) else {
        return;
      };
      binding.target_missing = missing;
      self.record_reported_present(link_path, time, false);
      let safe_time = current_time();
      self.scan.record_live_update(link_path);
      events.push(DirEvent::EntryChanged {
        dir: self.id,
        entry: link_path.clone(),
        mtime: safe_time,
        raw_mtime: Some(time),
        initial: false,
        kind: ChangeKind::Change,
        is_dir: false,
        is_symlink: false,
      });
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: link_path.clone(),
        safe_time,
        initial: false,
        kind: ChangeKind::Change,
      });
    } else if let Some(time) = mtime {
      self.scan.record_live_update(link_path);
      let mut dummy_effects = Vec::new();
      self.set_file_time(
        link_path,
        time,
        false,
        false,
        true,
        false,
        false,
        current_time(),
        events,
        &mut dummy_effects,
      );
    }
  }

  pub(crate) fn update_symlink_file_binding(
    &mut self,
    link_path: &InternedPath,
    next: Option<FileLinkTarget>,
    effects: &mut Vec<DirEffect>,
  ) {
    if let Some(next_target) = next {
      if let Some(existing) = self.symlink_file_targets.get_mut(link_path) {
        let same = match (&existing.target, &next_target) {
          (
            FileLinkTarget::Watched { real_path: a, .. },
            FileLinkTarget::Watched { real_path: b, .. },
          )
          | (FileLinkTarget::Ignored(a), FileLinkTarget::Ignored(b)) => a == b,
          _ => false,
        };
        if same {
          if std::mem::take(&mut existing.target_missing) {
            self.clear_file(link_path, FileRecord::clear_present);
          }
          if let FileLinkTarget::Watched { sub, .. } = next_target {
            effects.push(DirEffect::CloseSub(sub));
          }
          return;
        }
      }
      if let Some(old) = self.symlink_file_targets.insert(
        link_path.clone(),
        SymlinkFileBinding {
          target: next_target,
          target_missing: false,
        },
      ) {
        if let FileLinkTarget::Watched { sub, .. } = old.target {
          effects.push(DirEffect::CloseSub(sub));
        }
        self.clear_file(link_path, FileRecord::clear_present);
      }
    } else if let Some(old) = self.symlink_file_targets.remove(link_path) {
      if let FileLinkTarget::Watched { sub, .. } = old.target {
        effects.push(DirEffect::CloseSub(sub));
      }
      if !old.target_missing {
        self.clear_file(link_path, FileRecord::clear_present);
      }
    }
  }

  /// Evaluates async symlink resolution result when `follow_known_symlinks` runs.
  pub(crate) fn apply_symlink_resolved(
    &mut self,
    entry_path: &InternedPath,
    seq: u64,
    resolution: SymlinkResolution,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    if self.symlink_resolve_seq.get(entry_path).copied() != Some(seq) {
      return;
    }
    self.symlink_resolve_seq.remove(entry_path);
    match resolution {
      SymlinkResolution::File(link) => {
        effects.push(DirEffect::UpdateSymlinkFileTarget {
          link_dir: self.id,
          link_path: entry_path.clone(),
          next: Some(link),
        });
      }
      SymlinkResolution::Directory {
        real_path,
        birthtime,
        mtime,
      } => {
        self.set_directory(
          entry_path,
          birthtime,
          mtime,
          Some(real_path),
          false,
          events,
          effects,
        );
      }
      SymlinkResolution::Other => {
        effects.push(DirEffect::UpdateSymlinkFileTarget {
          link_dir: self.id,
          link_path: entry_path.clone(),
          next: None,
        });
      }
    }
  }

  pub(crate) fn check_entry_on_attach(
    &self,
    entry: &InternedPath,
    start_time: u64,
    is_missing_sub: bool,
    suppress_initial_missing: bool,
  ) -> Option<(ChangeKind, u64)> {
    let norm = normalize_dir_path(entry);
    let safe_time = self
      .files
      .get(entry)
      .and_then(|rec| rec.time)
      .map(|ft| ft.narrowed().safe_time)
      .or_else(|| {
        (start_time > 1)
          .then(|| self.directory_safe_times.get(&norm).copied())
          .flatten()
      })
      .unwrap_or(0);
    if safe_time > 0 {
      return (start_time > 0 && safe_time >= start_time).then_some((ChangeKind::Change, safe_time));
    }
    if self.scan.is_initial() {
      return self
        .scan
        .was_removed_during_initial(&norm)
        .then_some((ChangeKind::Unlink, 0));
    }
    if !self.scan.is_scanning()
      && !self.directories.contains_key(&norm)
      && !is_missing_sub
      && !suppress_initial_missing
    {
      let missing = start_time <= self.scan.initial_finished_at()
        || self.was_removed_since(&norm, start_time);
      if missing {
        return Some((ChangeKind::Unlink, 0));
      }
    }
    None
  }

  pub(crate) fn collect_dir_attach_events(
    &mut self,
    start_time: u64,
    parent_has_missing_for_self: bool,
    dir_mtime: Option<SystemTime>,
  ) -> Vec<(InternedPath, ChangeKind, u64)> {
    if !self.exists {
      if !self.scan.is_scanning()
        && !parent_has_missing_for_self
        && start_time <= self.scan.initial_finished_at()
      {
        return vec![(self.path.clone(), ChangeKind::UnlinkDir, 0)];
      }
      return Vec::new();
    }
    if start_time == 0 {
      return Vec::new();
    }
    let mut events = Vec::new();
    let mut emitted = InternedPathSet::default();
    for (path, rec) in &self.files {
      if let Some(ft) = rec.time {
        let safe = ft.narrowed().safe_time;
        if safe >= start_time && emitted.insert(path.clone()) {
          events.push((path.clone(), ChangeKind::Change, safe));
        }
      }
    }
    let mut max_subdir_safe = 0u64;
    if start_time > 1 {
      for (dir, &safe) in &self.directory_safe_times {
        if safe >= start_time && emitted.insert(dir.clone()) {
          max_subdir_safe = max_subdir_safe.max(safe);
          events.push((dir.clone(), ChangeKind::Change, safe));
        }
      }
    }
    if max_subdir_safe > 0 {
      self.record_observed_dir_time(FileTime::from_safe_time(max_subdir_safe));
    }
    if events.is_empty() {
      let mut own_changed = false;
      if start_time > 1
        && let Some(mtime) = dir_mtime
      {
        let dir_time = FileTime::initial(mtime);
        if dir_time.safe_time >= start_time {
          self.record_observed_dir_time(dir_time);
          own_changed = true;
        }
      }
      let latest = self.local_safe_time();
      if latest >= start_time || own_changed {
        events.push((self.path.clone(), ChangeKind::Change, latest.max(start_time)));
      }
    }
    events
  }
}
