use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;
use slotmap::SlotMap;

use super::{
  dir_node::{DirNode, FileLinkTarget},
  types::{
    ChangeKind, DirEffect, DirEvent, EntryStatOutcome, ScannedItem, SubId, Subscription,
  },
};
use crate::{
  directory_watcher::ScanMode,
  time::{FileTime, ReportedBaseline},
  watcher_manager::normalize_dir_path,
};

impl DirNode {
  pub(crate) fn apply_live_stat(
    &mut self,
    entry_path: &InternedPath,
    outcome: EntryStatOutcome,
    appeared: bool,
    explicit_remove: bool,
    injected: bool,
    follow_symlinks: bool,
    subs: &SlotMap<SubId, Subscription>,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    let norm = normalize_dir_path(entry_path);
    self.scan.record_live_update(entry_path);
    self.scan.record_live_update(&norm);
    self.mark_watch_event(current_time());

    match outcome {
      EntryStatOutcome::Missing { dir_missing } => {
        let removed = self.set_missing(entry_path, false, events, effects);
        if !removed && (explicit_remove || injected) {
          if self.has_external_file_or_missing_sub(entry_path, subs) {
            events.push(DirEvent::EntryRemoved {
              dir: self.id,
              entry: entry_path.clone(),
              is_file: true,
            });
          }
          if injected && !explicit_remove && self.nested_watching && self.exists {
            events.push(DirEvent::DirChanged {
              dir: self.id,
              item: entry_path.clone(),
              safe_time: current_time(),
              initial: false,
              kind: ChangeKind::Unlink,
            });
          }
        }
        if dir_missing && self.exists {
          self.on_directory_removed(true, events, effects);
          effects.push(DirEffect::SweepMissingAncestors {
            start: self.path.clone(),
          });
        }
      }
      EntryStatOutcome::Present {
        is_dir,
        is_symlink,
        effective_dir,
        mtime,
        birthtime,
        file_link,
        dir_link_real_path,
        ignored,
      } => {
        if ignored {
          return;
        }
        let is_watched_entry = self.has_entry_sub(entry_path);
        if is_watched_entry
          && !explicit_remove
          && let Some(m) = mtime
          && self.is_aged_duplicate(
            entry_path,
            m,
            is_dir,
            appeared,
            self.has_file_level_sub(entry_path, subs),
          )
        {
          return;
        }
        if explicit_remove {
          self.clear_file(entry_path, |rec| {
            rec.time = None;
            rec.reported = ReportedBaseline::Unknown;
          });
        }
        let treat_as_dir = effective_dir
          || (follow_symlinks
            && is_symlink
            && !is_dir
            && self.directories.contains_key(&norm)
            && dir_link_real_path.is_some());
        if follow_symlinks
          && self.nested_watching
          && !treat_as_dir
          && (is_symlink || self.symlink_file_targets.contains_key(entry_path))
        {
          let next = is_symlink.then_some(file_link).flatten();
          effects.push(DirEffect::UpdateSymlinkFileTarget {
            link_dir: self.id,
            link_path: entry_path.clone(),
            next,
          });
        }
        if treat_as_dir {
          self.set_directory(
            entry_path,
            birthtime,
            mtime,
            dir_link_real_path,
            false,
            events,
            effects,
          );
          if is_watched_entry && let Some(m) = mtime {
            self.record_reported_present(entry_path, m, true);
          }
        } else if let Some(m) = mtime {
          let updated = self.set_file_time(
            entry_path,
            m,
            false,
            false,
            !is_watched_entry && !explicit_remove,
            is_symlink,
            current_time(),
            events,
            effects,
          );
          if is_watched_entry && updated {
            self.record_reported_present(entry_path, m, false);
          }
        }
      }
    }
  }

  pub(crate) fn apply_scan_entries(
    &mut self,
    mode: ScanMode,
    dir_mtime: Option<SystemTime>,
    entries: Vec<ScannedItem>,
    follow_symlinks: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    let initial = mode.is_initial();
    self.exists = true;
    self.removal_reported = false;
    self.listed = true;

    if initial
      && self.nested_watching
      && let Some(mtime) = dir_mtime
    {
      let dir_time = FileTime::initial(mtime);
      self.record_observed_dir_time(dir_time);
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: self.path.clone(),
        safe_time: dir_time.safe_time,
        initial: true,
        kind: ChangeKind::Change,
      });
    }

    let now = current_time();
    let mut seen = InternedPathSet::default();
    for item in entries {
      let norm = normalize_dir_path(&item.path);
      seen.insert(item.path.clone());
      seen.insert(norm.clone());
      if self.scan.is_live_updated(&item.path) || self.scan.is_live_updated(&norm) {
        continue;
      }
      if item.is_dir {
        if let Some(binding) = self.symlink_file_targets.remove(&item.path)
          && let FileLinkTarget::Watched { sub, .. } = binding.target
        {
          effects.push(DirEffect::CloseSub(sub));
        }
        self.set_directory(
          &item.path,
          item.birthtime,
          item.mtime,
          item.dir_link_real_path,
          initial,
          events,
          effects,
        );
      } else {
        if follow_symlinks
          && self.nested_watching
          && (item.is_symlink || self.symlink_file_targets.contains_key(&item.path))
        {
          effects.push(DirEffect::UpdateSymlinkFileTarget {
            link_dir: self.id,
            link_path: item.path.clone(),
            next: item.file_link,
          });
        }
        if let Some(m) = item.mtime {
          self.set_file_time(&item.path, m, initial, true, true, item.is_symlink, now, events, effects);
        }
      }
    }

    let stale_files: Vec<_> = self
      .files
      .iter()
      .filter(|(p, rec)| rec.time.is_some() && !seen.contains(*p) && !self.scan.is_live_updated(p))
      .map(|(p, _)| p.clone())
      .collect();
    for stale in stale_files {
      self.set_missing(&stale, initial, events, effects);
    }

    let stale_dirs: Vec<_> = self
      .directories
      .keys()
      .filter(|d| !seen.contains(*d) && !self.scan.is_live_updated(d))
      .cloned()
      .collect();
    for stale_dir in stale_dirs {
      self.set_missing(&stale_dir, initial, events, effects);
    }

    if initial && self.scan.is_initial() && !self.scan.has_initial_scan_again() {
      self.scan.mark_initial_finished();
      for entry in self.entry_subs.keys() {
        if !seen.contains(entry)
          && !self.scan.is_live_updated(entry)
          && !self.directories.contains_key(&normalize_dir_path(entry))
        {
          events.push(DirEvent::EntryInitialMissing {
            dir: self.id,
            entry: entry.clone(),
          });
        }
      }
    }
  }
}
