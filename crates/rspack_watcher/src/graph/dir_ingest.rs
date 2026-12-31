use std::time::{SystemTime, UNIX_EPOCH};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;

use super::{
  dir_node::{ChildDirState, FileLinkTarget},
  dir_snapshot::{FileTimeUpdate, SubdirSync},
  engine::WatcherEngine,
  types::{
    ChangeKind, DirEvent, DirId, EntryStatOutcome, IgnoredEntryState, LiveStatFlags, PresentEntry,
    ScannedItem, ScannedItemKind, SubConsumer, SymlinkTarget,
  },
};
use crate::{
  paths::normalize_dir_path,
  scan::ScanMode,
  time::{FileRecord, FileTime, ReportedBaseline},
};

impl WatcherEngine {
  pub(crate) fn apply_live_stat(
    &mut self,
    dir_id: DirId,
    entry_path: &InternedPath,
    outcome: EntryStatOutcome,
    flags: LiveStatFlags,
    events: &mut Vec<DirEvent>,
  ) {
    let LiveStatFlags {
      appeared,
      explicit_remove,
      injected,
      ..
    } = flags;
    let norm = normalize_dir_path(entry_path);

    if let EntryStatOutcome::Ignored(state) = outcome {
      match state {
        IgnoredEntryState::Missing { dir_missing } => {
          let dir_path = self
            .dirs
            .get(dir_id)
            .filter(|dw| dir_missing && dw.exists)
            .map(|dw| dw.path.clone());
          if let Some(dir_path) = dir_path {
            self.on_directory_removed(dir_id, true, events);
            self.sweep_missing_ancestors(&dir_path);
          }
        }
        IgnoredEntryState::Present { .. } => {
          let child_dirs: Vec<DirId> = self
            .dirs
            .get(dir_id)
            .and_then(|dw| dw.entry_subs.get(&norm))
            .map_or_default(|sub_ids| {
              sub_ids
                .iter()
                .filter_map(|&sub_id| {
                  let sub = self.subs.get(sub_id)?;
                  if !sub.closed
                    && let SubConsumer::ParentGuard { child_dir } = sub.consumer
                  {
                    Some(child_dir)
                  } else {
                    None
                  }
                })
                .collect()
            });
          for child_dir in child_dirs {
            self.recover_directory(child_dir, current_time());
          }
        }
      }
      return;
    }

    {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return;
      };
      dw.scan.record_live_update(entry_path);
      dw.scan.record_live_update(&norm);
      if !flags.suppress_dir_events {
        dw.mark_watch_event(current_time());
      }
    }

    match outcome {
      EntryStatOutcome::Ignored(_) => unreachable!(),
      EntryStatOutcome::Missing { dir_missing } => {
        let already_absent = self
          .dirs
          .get(dir_id)
          .and_then(|dw| dw.files.get(entry_path))
          .is_some_and(|r| r.reported == ReportedBaseline::Absent);
        let removed = self.set_missing(dir_id, entry_path, false, events);
        let dir_path = {
          let Some(dw) = self.dirs.get_mut(dir_id) else {
            return;
          };
          if !removed
            && ((explicit_remove
              && !already_absent
              && dw.exists
              && dw.has_entry_removal_sub(entry_path, &self.subs))
              || injected)
          {
            if explicit_remove && !injected {
              dw.mark_reported_absent(entry_path);
            }
            if dw.has_entry_removal_sub(entry_path, &self.subs) {
              events.push(DirEvent::EntryRemoved {
                dir: dw.id,
                entry: entry_path.clone(),
              });
            }
          }
          if !removed
            && !dir_missing
            && dw.exists
            && dw.nested_watching
            && (injected || (explicit_remove && dw.scan.is_initial()))
          {
            events.push(DirEvent::DirChanged {
              dir: dw.id,
              item: entry_path.clone(),
              safe_time: current_time(),
              initial: false,
              kind: ChangeKind::Unlink,
            });
          }
          (dir_missing && dw.exists).then(|| dw.path.clone())
        };
        if let Some(dir_path) = dir_path {
          self.on_directory_removed(dir_id, true, events);
          self.sweep_missing_ancestors(&dir_path);
        }
      }
      EntryStatOutcome::Present(entry) => {
        if !self.dirs.get(dir_id).is_some_and(|dw| dw.exists) {
          self.recover_directory(dir_id, current_time());
        }
        let (is_dir, is_symlink, mtime) = match &entry {
          PresentEntry::File { mtime } => (false, false, *mtime),
          PresentEntry::Directory { mtime, .. } => (true, false, *mtime),
          PresentEntry::Symlink { mtime, .. } => (false, true, *mtime),
        };
        let (is_watched_entry, symlink_target_changed, nested_watching, replaced_on_disk) = {
          let Some(dw) = self.dirs.get(dir_id) else {
            return;
          };
          let is_watched_entry = dw.has_entry_sub(entry_path);
          let symlink_target_changed = self.follow_symlinks
            && dw.nested_watching
            && !is_dir
            && (is_symlink
              || dw.symlink_file_targets.contains_key(entry_path)
              || dw.directories.contains_key(&norm))
            && match &entry {
              PresentEntry::Symlink {
                target: SymlinkTarget::Directory(next_dir),
                ..
              } => dw.directories.get(&norm).and_then(ChildDirState::real_path) != Some(next_dir),
              PresentEntry::Symlink {
                target: SymlinkTarget::File(next),
                ..
              } => {
                dw.directories.contains_key(&norm)
                  || dw
                    .symlink_file_targets
                    .get(entry_path)
                    .is_none_or(|old| !old.target.matches_file_link(next))
              }
              _ => {
                dw.symlink_file_targets.contains_key(entry_path)
                  || dw.directories.contains_key(&norm)
              }
            };
          if is_watched_entry
            && !symlink_target_changed
            && !dw.replaced_on_disk
            && let Some(m) = mtime
            && (!injected || !explicit_remove)
            && dw.is_aged_duplicate(
              entry_path,
              m,
              is_dir,
              appeared,
              dw.has_file_level_sub(entry_path, &self.subs),
            )
          {
            return;
          }
          let should_update_file_link = self.follow_symlinks
            && dw.nested_watching
            && (is_symlink || dw.symlink_file_targets.contains_key(entry_path));
          (
            is_watched_entry,
            symlink_target_changed,
            should_update_file_link,
            dw.replaced_on_disk,
          )
        };
        let (dir_info, file_link_next) = match entry {
          PresentEntry::Directory { birthtime, .. } => (Some((birthtime, None)), None),
          PresentEntry::Symlink {
            target: SymlinkTarget::Directory(real_path),
            ..
          } if self.follow_symlinks
            && self.dirs.get(dir_id).is_some_and(|dw| dw.nested_watching) =>
          {
            (Some((UNIX_EPOCH, Some(real_path))), None)
          }
          PresentEntry::Symlink {
            target: SymlinkTarget::File(link),
            ..
          } => (None, Some(link)),
          PresentEntry::File { .. } | PresentEntry::Symlink { .. } => (None, None),
        };
        if dir_info.is_none() && nested_watching {
          self.update_symlink_file_target(dir_id, entry_path.clone(), file_link_next);
        }
        if let Some((birthtime, dir_link_real_path)) = dir_info {
          let watched_sub = self
            .dirs
            .get_mut(dir_id)
            .and_then(|dw| dw.symlink_file_targets.remove(entry_path))
            .and_then(|binding| match binding.target {
              FileLinkTarget::Watched { sub, .. } => Some(sub),
              FileLinkTarget::Ignored(_) => None,
            });
          if let Some(sub) = watched_sub {
            self.close_sub(sub);
          }
          let sync = self.sync_subdirectory(
            dir_id,
            entry_path,
            birthtime,
            mtime,
            dir_link_real_path,
            false,
            events,
          );
          if let Some(dw) = self.dirs.get_mut(dir_id) {
            if sync == SubdirSync::Existing {
              dw.emit_existing_subdir_change(&norm, mtime, is_watched_entry, events);
            }
            if is_watched_entry && let Some(m) = mtime {
              dw.record_reported_present(entry_path, m, true);
            }
          }
        } else if let Some(m) = mtime {
          let now = current_time();
          let updated = self.set_file_time(
            dir_id,
            entry_path,
            m,
            FileTimeUpdate {
              initial: false,
              ignore_when_equal: false,
              check_aged_same_mtime: !is_watched_entry
                && !explicit_remove
                && !symlink_target_changed
                && !replaced_on_disk,
              appeared,
              is_symlink,
              now,
            },
            events,
          );
          if is_watched_entry
            && updated
            && let Some(dw) = self.dirs.get_mut(dir_id)
          {
            dw.record_reported_present(entry_path, m, false);
          }
        }
      }
    }
  }

  pub(crate) fn apply_scan_entries(
    &mut self,
    dir_id: DirId,
    mode: ScanMode,
    dir_mtime: Option<SystemTime>,
    entries: Vec<ScannedItem>,
    was_unreadable: bool,
    events: &mut Vec<DirEvent>,
  ) -> bool {
    let initial = mode.is_initial();
    let now = current_time();
    let (was_exists, replaced_on_disk, promoting_symlinks) = {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return false;
      };
      let was_exists = dw.exists;
      let replaced_on_disk = std::mem::take(&mut dw.replaced_on_disk);
      let promoting_symlinks = std::mem::take(&mut dw.promoting_nested_symlinks);
      dw.exists = true;
      dw.removal_reported = false;

      if initial
        && dw.nested_watching
        && let Some(mtime) = dir_mtime
      {
        let dir_time = FileTime::initial(mtime);
        dw.record_observed_dir_time(dir_time);
        events.push(DirEvent::DirChanged {
          dir: dw.id,
          item: dw.path.clone(),
          safe_time: dir_time.safe_time,
          initial: true,
          kind: ChangeKind::Change,
        });
      }

      if was_unreadable && !initial && dw.nested_watching {
        events.push(DirEvent::DirChanged {
          dir: dw.id,
          item: dw.path.clone(),
          safe_time: now,
          initial: false,
          kind: ChangeKind::Change,
        });
      }
      (was_exists, replaced_on_disk, promoting_symlinks)
    };

    let mut seen = InternedPathSet::default();
    for item in entries {
      let norm = normalize_dir_path(&item.path);
      seen.insert(item.path.clone());
      seen.insert(norm.clone());
      let Some(dw) = self.dirs.get(dir_id) else {
        return false;
      };
      if dw.scan.is_live_updated(&item.path) || dw.scan.is_live_updated(&norm) {
        continue;
      }
      match item.kind {
        ScannedItemKind::Unreadable => {}
        ScannedItemKind::Directory {
          birthtime,
          mtime,
          dir_link_real_path,
        } => {
          let silent_promotion = !initial
            && !replaced_on_disk
            && dir_link_real_path.is_some()
            && promoting_symlinks.contains(&norm);
          let watched_sub = self.dirs.get_mut(dir_id).and_then(|dw| {
            let sub = dw
              .symlink_file_targets
              .remove(&item.path)
              .and_then(|binding| match binding.target {
                FileLinkTarget::Watched { sub, .. } => Some(sub),
                FileLinkTarget::Ignored(_) => None,
              });
            if silent_promotion {
              dw.clear_file(&norm, FileRecord::clear_present);
            }
            sub
          });
          if let Some(sub) = watched_sub {
            self.close_sub(sub);
          }
          let sync = self.sync_subdirectory(
            dir_id,
            &item.path,
            birthtime,
            mtime,
            dir_link_real_path,
            initial || silent_promotion,
            events,
          );
          if replaced_on_disk
            && !initial
            && sync == SubdirSync::Existing
            && let Some(dw) = self.dirs.get_mut(dir_id)
            && dw.has_entry_sub(&norm)
          {
            dw.emit_existing_subdir_change(&norm, mtime, true, events);
            if let Some(m) = mtime {
              dw.record_reported_present(&norm, m, true);
            }
          }
        }
        ScannedItemKind::File {
          mtime,
          is_symlink,
          file_link,
        } => {
          let (should_update_file_link, is_still_dangling, force_report, is_new_entry) = {
            let Some(dw) = self.dirs.get(dir_id) else {
              return false;
            };
            let had_binding = dw.symlink_file_targets.get(&item.path);
            let was_dangling = had_binding.is_some_and(|b| b.target_missing);
            let is_still_dangling = was_dangling && is_symlink && file_link.is_none();
            let newly_dangling =
              had_binding.is_some_and(|b| !b.target_missing) && is_symlink && file_link.is_none();
            let should_update_file_link = self.follow_symlinks
              && dw.nested_watching
              && (is_symlink || dw.symlink_file_targets.contains_key(&item.path));
            let force_report = (was_dangling && !is_symlink) || newly_dangling || replaced_on_disk;
            let is_new_entry = !dw
              .files
              .get(&item.path)
              .is_some_and(|rec| rec.time.is_some());
            (
              should_update_file_link,
              is_still_dangling,
              force_report,
              is_new_entry,
            )
          };
          if should_update_file_link {
            self.update_symlink_file_target(dir_id, item.path.clone(), file_link);
          }
          if is_still_dangling {
            if let Some(dw) = self.dirs.get_mut(dir_id)
              && let Some(rec) = dw.files.get_mut(&item.path)
            {
              rec.time = Some(FileTime::initial(mtime));
            }
          } else {
            self.set_file_time(
              dir_id,
              &item.path,
              mtime,
              FileTimeUpdate {
                initial,
                ignore_when_equal: !force_report,
                check_aged_same_mtime: !force_report,
                appeared: is_new_entry,
                is_symlink,
                now,
              },
              events,
            );
            if replaced_on_disk
              && let Some(dw) = self.dirs.get_mut(dir_id)
              && dw.has_entry_sub(&item.path)
            {
              dw.record_reported_present(&item.path, mtime, false);
            }
          }
        }
      }
    }

    let (stale_files, stale_dirs) = {
      let Some(dw) = self.dirs.get(dir_id) else {
        return false;
      };
      let stale_files: Vec<_> = dw
        .files
        .iter()
        .filter(|(p, rec)| rec.time.is_some() && !seen.contains(*p) && !dw.scan.is_live_updated(p))
        .map(|(p, _)| p.clone())
        .collect();
      let stale_dirs: Vec<_> = dw
        .directories
        .keys()
        .filter(|d| !seen.contains(*d) && !dw.scan.is_live_updated(d))
        .cloned()
        .collect();
      (stale_files, stale_dirs)
    };
    for stale in stale_files {
      self.set_missing(dir_id, &stale, initial, events);
    }
    for stale_dir in stale_dirs {
      self.set_missing(dir_id, &stale_dir, initial, events);
    }

    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return false;
    };
    if initial && dw.scan.is_initial() && !dw.scan.has_initial_scan_again() {
      dw.scan.mark_scan_finished();
      dw.scan.clear_pending_missing_checks();
      for entry in dw.entry_subs.keys() {
        if !seen.contains(entry)
          && !dw.scan.is_live_updated(entry)
          && !dw.directories.contains_key(&normalize_dir_path(entry))
        {
          events.push(DirEvent::EntryInitialMissing {
            dir: dw.id,
            entry: entry.clone(),
          });
        }
      }
    } else if !initial && !dw.scan.is_initial() && !dw.scan.has_scan_again() {
      dw.scan.mark_scan_finished();
      for entry in dw.scan.take_pending_missing_checks() {
        if dw.entry_subs.contains_key(&entry)
          && !seen.contains(&entry)
          && !dw.scan.is_live_updated(&entry)
          && !dw.files.get(&entry).is_some_and(|rec| rec.time.is_some())
          && !dw.directories.contains_key(&normalize_dir_path(&entry))
        {
          events.push(DirEvent::EntryInitialMissing { dir: dw.id, entry });
        }
      }
    }

    let mut recovered_on_scan = false;
    if !was_exists && dw.exists {
      if dw.os_watch.is_none() {
        let os_id = self.event_source.acquire(dir_id, dw.path.clone());
        dw.os_watch = Some(os_id);
      }
      recovered_on_scan = true;
    }
    recovered_on_scan
  }
}
