use std::time::{SystemTime, UNIX_EPOCH};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;
use slotmap::SlotMap;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  dir_snapshot::{FileTimeUpdate, SubdirSync},
  types::{
    ChangeKind, DirEffect, DirEvent, EntryStatOutcome, IgnoredEntryState, LiveStatFlags,
    PresentEntry, ScannedItem, ScannedItemKind, SubConsumer, SubId, Subscription, SymlinkTarget,
  },
};
use crate::{
  paths::normalize_dir_path,
  scan::ScanMode,
  time::{FileRecord, FileTime, ReportedBaseline},
};

impl DirNode {
  #[allow(clippy::too_many_arguments)]
  pub(crate) fn apply_live_stat(
    &mut self,
    entry_path: &InternedPath,
    outcome: EntryStatOutcome,
    flags: LiveStatFlags,
    follow_symlinks: bool,
    subs: &SlotMap<SubId, Subscription>,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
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
          if dir_missing && self.exists {
            self.on_directory_removed(true, events, effects);
            effects.push(DirEffect::SweepMissingAncestors {
              start: self.path.clone(),
            });
          }
        }
        IgnoredEntryState::Present { .. } => {
          if let Some(sub_ids) = self.entry_subs.get(&norm) {
            for &sub_id in sub_ids {
              if let Some(sub) = subs.get(sub_id)
                && !sub.closed
                && let SubConsumer::ParentGuard { child_dir } = sub.consumer
              {
                effects.push(DirEffect::RecoverDirectory {
                  dir: child_dir,
                  mtime: current_time(),
                });
              }
            }
          }
        }
      }
      return;
    }

    self.scan.record_live_update(entry_path);
    self.scan.record_live_update(&norm);
    if !flags.suppress_dir_events {
      self.mark_watch_event(current_time());
    }

    match outcome {
      EntryStatOutcome::Ignored(_) | EntryStatOutcome::Unreadable => unreachable!(),
      EntryStatOutcome::Missing { dir_missing } => {
        let already_absent = self
          .files
          .get(entry_path)
          .is_some_and(|r| r.reported == ReportedBaseline::Absent);
        let removed = self.set_missing(entry_path, false, events, effects);
        if !removed
          && ((explicit_remove
            && !already_absent
            && self.exists
            && self.has_entry_removal_sub(entry_path, subs))
            || injected)
        {
          if explicit_remove && !injected {
            self.mark_reported_absent(entry_path);
          }
          if self.has_entry_removal_sub(entry_path, subs) {
            events.push(DirEvent::EntryRemoved {
              dir: self.id,
              entry: entry_path.clone(),
            });
          }
        }
        if !removed
          && !dir_missing
          && self.exists
          && self.nested_watching
          && (injected || (explicit_remove && self.scan.is_initial()))
        {
          events.push(DirEvent::DirChanged {
            dir: self.id,
            item: entry_path.clone(),
            safe_time: current_time(),
            initial: false,
            kind: ChangeKind::Unlink,
          });
        }
        if dir_missing && self.exists {
          self.on_directory_removed(true, events, effects);
          effects.push(DirEffect::SweepMissingAncestors {
            start: self.path.clone(),
          });
        }
      }
      EntryStatOutcome::Present(entry) => {
        if !self.exists {
          effects.push(DirEffect::RecoverDirectory {
            dir: self.id,
            mtime: current_time(),
          });
        }
        let (is_dir, is_symlink, mtime) = match &entry {
          PresentEntry::File { mtime } => (false, false, *mtime),
          PresentEntry::Directory { mtime, .. } => (true, false, *mtime),
          PresentEntry::Symlink { mtime, .. } => (false, true, *mtime),
        };
        let is_watched_entry = self.has_entry_sub(entry_path);
        let symlink_target_changed = follow_symlinks
          && self.nested_watching
          && !is_dir
          && (is_symlink
            || self.symlink_file_targets.contains_key(entry_path)
            || self.directories.contains_key(&norm))
          && match &entry {
            PresentEntry::Symlink {
              target: SymlinkTarget::Directory(next_dir),
              ..
            } => {
              self
                .directories
                .get(&norm)
                .and_then(ChildDirState::real_path)
                != Some(next_dir)
            }
            PresentEntry::Symlink {
              target: SymlinkTarget::File(next),
              ..
            } => {
              self.directories.contains_key(&norm)
                || self
                  .symlink_file_targets
                  .get(entry_path)
                  .is_none_or(|old| !old.target.matches_file_link(next))
            }
            _ => {
              self.symlink_file_targets.contains_key(entry_path)
                || self.directories.contains_key(&norm)
            }
          };
        // A directory may also be watched as a file entry. Preserve the
        // removal of that entry without closing a still-live nested watcher.
        if explicit_remove
          && is_dir
          && self.directories.contains_key(&norm)
          && self.has_file_level_sub(entry_path, subs)
        {
          self.record_entry_removal(&norm, ChangeKind::UnlinkDir, false, true, events);
        }
        if is_watched_entry
          && !symlink_target_changed
          && !self.replaced_on_disk
          && let Some(m) = mtime
          && (!injected || !explicit_remove)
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
        let (dir_info, file_link_next) = match entry {
          PresentEntry::Directory { birthtime, .. } => (Some((birthtime, None)), None),
          PresentEntry::Symlink {
            target: SymlinkTarget::Directory(real_path),
            ..
          } if follow_symlinks && self.nested_watching => {
            (Some((UNIX_EPOCH, Some(real_path))), None)
          }
          PresentEntry::Symlink {
            target: SymlinkTarget::File(link),
            ..
          } => (None, Some(link)),
          PresentEntry::File { .. } | PresentEntry::Symlink { .. } => (None, None),
        };
        if follow_symlinks
          && self.nested_watching
          && dir_info.is_none()
          && (is_symlink || self.symlink_file_targets.contains_key(entry_path))
        {
          effects.push(DirEffect::UpdateSymlinkFileTarget {
            link_dir: self.id,
            link_path: entry_path.clone(),
            next: file_link_next,
          });
        }
        if let Some((birthtime, dir_link_real_path)) = dir_info {
          if let Some(binding) = self.symlink_file_targets.remove(entry_path)
            && let FileLinkTarget::Watched { sub, .. } = binding.target
          {
            effects.push(DirEffect::CloseSub(sub));
          }
          let sync = self.sync_subdirectory(
            entry_path,
            birthtime,
            mtime,
            dir_link_real_path,
            false,
            events,
            effects,
          );
          if sync == SubdirSync::Existing {
            self.emit_existing_subdir_change(&norm, mtime, is_watched_entry, events);
          }
          if is_watched_entry && let Some(m) = mtime {
            self.record_reported_present(entry_path, m, true);
          }
        } else if let Some(m) = mtime {
          let now = current_time();
          let updated = self.set_file_time(
            entry_path,
            m,
            FileTimeUpdate {
              initial: false,
              ignore_when_equal: false,
              check_aged_same_mtime: !is_watched_entry
                && !explicit_remove
                && !symlink_target_changed
                && !self.replaced_on_disk,
              appeared,
              is_symlink,
              now,
            },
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

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn apply_scan_entries(
    &mut self,
    mode: ScanMode,
    dir_mtime: Option<SystemTime>,
    entries: Vec<ScannedItem>,
    follow_symlinks: bool,
    was_unreadable: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    let initial = mode.is_initial();
    let replaced_on_disk = std::mem::take(&mut self.replaced_on_disk);
    let promoting_symlinks = std::mem::take(&mut self.promoting_nested_symlinks);
    self.exists = true;
    self.removal_reported = false;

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
    if was_unreadable && !initial && self.nested_watching {
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: self.path.clone(),
        safe_time: now,
        initial: false,
        kind: ChangeKind::Change,
      });
    }
    let mut seen = InternedPathSet::default();
    for item in entries {
      let norm = normalize_dir_path(&item.path);
      seen.insert(item.path.clone());
      seen.insert(norm.clone());
      if self.scan.is_live_updated(&item.path) || self.scan.is_live_updated(&norm) {
        continue;
      }
      // An ancestor replacement invalidates old watches even when a child
      // kept its name. Use the same scan result for both sides of the edge.
      if replaced_on_disk
        && let Some(ChildDirState::Nested { sub, .. }) = self.directories.get(&norm)
      {
        match &item.kind {
          ScannedItemKind::Directory { .. } => effects.push(DirEffect::RestartNested(*sub)),
          ScannedItemKind::File { .. } => effects.push(DirEffect::RemoveNested(*sub)),
          ScannedItemKind::Unreadable => {}
        }
      }
      match item.kind {
        ScannedItemKind::Unreadable => {}
        ScannedItemKind::Directory {
          birthtime,
          mtime,
          dir_link_real_path,
        } => {
          if let Some(binding) = self.symlink_file_targets.remove(&item.path)
            && let FileLinkTarget::Watched { sub, .. } = binding.target
          {
            effects.push(DirEffect::CloseSub(sub));
          }
          let silent_promotion = !initial
            && !replaced_on_disk
            && dir_link_real_path.is_some()
            && promoting_symlinks.contains(&norm);
          if silent_promotion {
            self.clear_file(&norm, FileRecord::clear_present);
          }
          let sync = self.sync_subdirectory(
            &item.path,
            birthtime,
            mtime,
            dir_link_real_path,
            initial || silent_promotion,
            events,
            effects,
          );
          if replaced_on_disk
            && !initial
            && sync == SubdirSync::Existing
            && self.has_entry_sub(&norm)
          {
            self.emit_existing_subdir_change(&norm, mtime, true, events);
            if let Some(m) = mtime {
              self.record_reported_present(&norm, m, true);
            }
          }
        }
        ScannedItemKind::File {
          mtime,
          is_symlink,
          file_link,
        } => {
          let had_binding = self.symlink_file_targets.get(&item.path);
          let was_dangling = had_binding.is_some_and(|b| b.target_missing);
          let is_still_dangling = was_dangling && is_symlink && file_link.is_none();
          let newly_dangling =
            had_binding.is_some_and(|b| !b.target_missing) && is_symlink && file_link.is_none();
          if follow_symlinks
            && self.nested_watching
            && (is_symlink || self.symlink_file_targets.contains_key(&item.path))
          {
            effects.push(DirEffect::UpdateSymlinkFileTarget {
              link_dir: self.id,
              link_path: item.path.clone(),
              next: file_link,
            });
          }
          if is_still_dangling {
            if let Some(rec) = self.files.get_mut(&item.path) {
              rec.time = Some(FileTime::initial(mtime));
            }
          } else {
            let force_report = (was_dangling && !is_symlink) || newly_dangling || replaced_on_disk;
            let is_new_entry = !self
              .files
              .get(&item.path)
              .is_some_and(|rec| rec.time.is_some());
            self.set_file_time(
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
              effects,
            );
            if replaced_on_disk && self.has_entry_sub(&item.path) {
              self.record_reported_present(&item.path, mtime, false);
            }
          }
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
      if replaced_on_disk
        && let Some(ChildDirState::Nested { sub, .. }) = self.directories.get(&stale_dir)
      {
        effects.push(DirEffect::RemoveNested(*sub));
      }
      self.set_missing(&stale_dir, initial, events, effects);
    }

    if initial && self.scan.is_initial() && !self.scan.has_initial_scan_again() {
      self.scan.mark_scan_finished();
      self.scan.clear_pending_missing_checks();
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
    } else if !initial && !self.scan.is_initial() && !self.scan.has_scan_again() {
      self.scan.mark_scan_finished();
      for entry in self.scan.take_pending_missing_checks() {
        if self.entry_subs.contains_key(&entry)
          && !seen.contains(&entry)
          && !self.scan.is_live_updated(&entry)
          && !self.files.get(&entry).is_some_and(|rec| rec.time.is_some())
          && !self.directories.contains_key(&normalize_dir_path(&entry))
        {
          events.push(DirEvent::EntryInitialMissing {
            dir: self.id,
            entry,
          });
        }
      }
    }
  }
}
