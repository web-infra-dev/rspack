use std::{collections::VecDeque, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::{fx_hash::FxHashSet, time::current_time};

use super::{
  engine::WatcherEngine,
  types::{ChangeKind, DirEvent, DirId, ExistingDirChange, ExternalEntryKind, SubConsumer},
};
use crate::{
  EventBatch, FsEvent, FsEventKind, RawEvent, RawEventKind, RawEventList, ResolvedEvents,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
};

#[derive(Default)]
struct UniqueBatch {
  items: EventBatch,
  indices: InternedPathMap<usize>,
}

impl UniqueBatch {
  fn push(&mut self, path: InternedPath, kind: FsEventKind) {
    if let Some(&idx) = self.indices.get(&path) {
      self.items[idx].kind = kind;
    } else {
      let idx = self.items.len();
      self.indices.insert(path.clone(), idx);
      self.items.push(FsEvent { path, kind });
    }
  }

  fn into_vec(self) -> EventBatch {
    self.items
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawPolarity {
  Change,
  Remove,
  ContextRemove,
}

impl From<RawEventKind> for RawPolarity {
  fn from(kind: RawEventKind) -> Self {
    match kind {
      RawEventKind::Change | RawEventKind::Create => Self::Change,
      RawEventKind::Remove => Self::Remove,
      RawEventKind::ContextRemove => Self::ContextRemove,
    }
  }
}

#[derive(Default)]
struct RawEventBatch {
  items: RawEventList,
  last_polarity: InternedPathMap<RawPolarity>,
}

impl RawEventBatch {
  fn push(&mut self, path: InternedPath, kind: impl Into<RawEventKind>) {
    let kind = kind.into();
    let polarity = RawPolarity::from(kind);
    if self.last_polarity.get(&path) == Some(&polarity) {
      return;
    }
    self.last_polarity.insert(path.clone(), polarity);
    self.items.push(RawEvent { path, kind });
  }

  fn into_vec(self) -> RawEventList {
    self.items
  }
}

fn prepend_followups(queue: &mut VecDeque<DirEvent>, followups: Vec<DirEvent>) {
  for event in followups.into_iter().rev() {
    queue.push_front(event);
  }
}

fn change_to_fs_kind(kind: ChangeKind, initial: bool) -> FsEventKind {
  if initial {
    return FsEventKind::Change;
  }
  match kind {
    ChangeKind::Add | ChangeKind::AddDir => FsEventKind::Create,
    ChangeKind::Change | ChangeKind::ExistingDir(_) => FsEventKind::Change,
    ChangeKind::Unlink | ChangeKind::UnlinkDir => FsEventKind::Remove,
  }
}

impl WatcherEngine {
  fn has_existing_ancestor_external_dir(&self, start_dir: DirId) -> bool {
    let mut queue = VecDeque::new();
    let mut visited = FxHashSet::default();
    queue.push_back(start_dir);
    visited.insert(start_dir);
    while let Some(dir_id) = queue.pop_front() {
      let Some(dw) = self.dirs.get(dir_id) else {
        continue;
      };
      if !dw.exists {
        continue;
      }
      if dw.has_external_sub(&self.subs) {
        return true;
      }
      for &sub_id in &dw.self_subs {
        let Some(sub) = self.subs.get(sub_id) else {
          continue;
        };
        if !sub.is_active() {
          continue;
        }
        if let SubConsumer::NestedChild { parent_dir, .. } = sub.consumer
          && visited.insert(parent_dir)
        {
          queue.push_back(parent_dir);
        }
      }
    }
    false
  }

  /// Iterative trampoline draining `attach_notices` and `dispatch_queue` along
  /// `Subscription` edges without recursive mutable borrows.
  pub(crate) fn drain_dispatch(&mut self) -> Option<ResolvedEvents> {
    if self
      .active_watch_batch
      .as_ref()
      .is_some_and(|batch| batch.has_pending_rebinds)
    {
      return None;
    }
    let mut dependencies = UniqueBatch::default();
    let mut raw = RawEventBatch::default();
    let mut recovered = UniqueBatch::default();
    let mut prop_queue = VecDeque::<(DirId, InternedPath, bool)>::new();
    let mut prop_visited = FxHashSet::<(DirId, bool)>::default();
    let mut back_on_disk = Vec::<(DirId, InternedPath)>::new();
    let mut dirty_symlink_logicals = Vec::<LogicalPath>::new();
    let mut dirty_affected_paths = Vec::<InternedPath>::new();

    let attach_notices = if self.active_watch_batch.is_some() {
      Vec::new()
    } else {
      std::mem::take(&mut self.attach_notices)
    };
    for notice in attach_notices {
      let Some(sub) = self.subs.get(notice.sub_id).cloned() else {
        continue;
      };
      if !sub.is_active() {
        continue;
      }
      if notice.kind == ChangeKind::UnlinkDir && self.dirs.get(sub.dir).is_some_and(|dw| dw.exists)
      {
        continue;
      }
      match sub.consumer {
        SubConsumer::ExternalEntry {
          kind,
          logical,
          suppress_initial_missing,
        } => {
          if notice.kind == ChangeKind::Unlink {
            if matches!(kind, ExternalEntryKind::Missing)
              || suppress_initial_missing
              || self.has_exact_logical_missing(&logical)
            {
              continue;
            }
            let p = logical.into_interned();
            dependencies.push(p.clone(), FsEventKind::Remove);
            raw.push(p, FsEventKind::Remove);
          } else {
            let p = logical.into_interned();
            dependencies.push(p.clone(), FsEventKind::Change);
            raw.push(p, FsEventKind::Change);
          }
        }
        SubConsumer::ExternalDir {
          logical,
          suppress_initial_missing,
        } => {
          if notice.kind == ChangeKind::UnlinkDir {
            if suppress_initial_missing || self.has_normalized_logical_missing(&logical) {
              continue;
            }
            let p = logical.into_interned();
            dependencies.push(p.clone(), FsEventKind::Remove);
            raw.push(p, FsEventKind::Remove);
          } else {
            let dep = logical.into_interned();
            dependencies.push(dep, FsEventKind::Change);
            raw.push(notice.item, FsEventKind::Change);
          }
        }
        SubConsumer::NestedChild {
          parent_dir,
          entry_path,
          appeared,
        } => {
          if appeared && notice.kind == ChangeKind::Change && notice.item == entry_path {
            continue;
          }
          self.dispatch_queue.push_back(DirEvent::DirChanged {
            dir: parent_dir,
            item: notice.item,
            safe_time: notice.safe_time,
            initial: !appeared,
            kind: notice.kind,
          });
        }
        SubConsumer::SymlinkFileTarget {
          link_dir,
          link_path,
        } => {
          if notice.kind != ChangeKind::Unlink {
            if let Some(dw) = self.dirs.get_mut(link_dir) {
              dw.record_observed_dir_time(crate::time::FileTime::from_safe_time(notice.safe_time));
            }
            self.dispatch_queue.push_back(DirEvent::DirChanged {
              dir: link_dir,
              item: link_path,
              safe_time: notice.safe_time,
              initial: true,
              kind: ChangeKind::Change,
            });
          }
        }
        SubConsumer::ParentGuard { .. } => {}
      }
    }

    while let Some(ev) = self.dispatch_queue.pop_front() {
      if let Some(batch) = self.active_watch_batch.as_mut()
        && matches!(
          ev,
          DirEvent::EntryInitialMissing { .. } | DirEvent::DirInitialMissing { .. }
        )
      {
        batch.deferred_initial_missing.push(ev);
        continue;
      }
      let mut followups = Vec::new();
      match ev {
        DirEvent::EntryChanged {
          dir,
          entry,
          mtime,
          raw_mtime,
          initial,
          kind,
          is_symlink,
        } => {
          let Some(sub_ids) = self
            .dirs
            .get(dir)
            .and_then(|dw| dw.entry_subs.get(&entry))
            .cloned()
          else {
            continue;
          };
          for sub_id in sub_ids {
            let Some(sub) = self.subs.get(sub_id).cloned() else {
              continue;
            };
            if !sub.is_active() || (initial && mtime < sub.start_time) {
              continue;
            }
            match sub.consumer {
              SubConsumer::ExternalEntry {
                kind: ek, logical, ..
              } => {
                if let ChangeKind::ExistingDir(change) = kind {
                  if ek == ExternalEntryKind::Missing && change != ExistingDirChange::Injected {
                    continue;
                  }
                  if ek == ExternalEntryKind::File
                    && change == ExistingDirChange::Replaced
                    && self.dir_by_path.contains_key(&entry)
                  {
                    // File subscribers observe the replacement even though the path stayed a directory.
                    followups.push(DirEvent::LogicalEntry {
                      path: logical.as_interned().clone(),
                      kind: FsEventKind::Remove,
                      initial: false,
                    });
                    followups.push(DirEvent::DirChanged {
                      dir,
                      item: entry.clone(),
                      safe_time: mtime,
                      initial: false,
                      kind: ChangeKind::UnlinkDir,
                    });
                  }
                }
                if self.follow_symlinks
                  && is_symlink
                  && matches!(ek, ExternalEntryKind::File | ExternalEntryKind::Missing)
                {
                  dirty_symlink_logicals.push(logical.clone());
                }
                let fs_kind =
                  if matches!(ek, ExternalEntryKind::FileHop | ExternalEntryKind::DirHop) {
                    FsEventKind::Change
                  } else {
                    change_to_fs_kind(kind, initial)
                  };
                let p = logical.into_interned();
                if !is_symlink && let Some(dw) = self.dirs.get_mut(dir) {
                  if matches!(kind, ChangeKind::ExistingDir(_)) {
                    dw.directory_safe_times.insert(entry.clone(), mtime);
                  }
                  if let Some(m) = raw_mtime
                    && dw.directories.contains_key(&normalize_dir_path(&entry))
                  {
                    dw.record_reported_present(&entry, m, true);
                  }
                }
                followups.push(DirEvent::LogicalEntry {
                  path: p,
                  kind: fs_kind,
                  initial,
                });
              }
              SubConsumer::ParentGuard { child_dir } => {
                if self.follow_symlinks {
                  dirty_affected_paths.push(entry.clone());
                }
                if !self.unreadable_dirs.contains(&child_dir) {
                  self.recover_directory_with_events(child_dir, mtime, &mut followups);
                }
              }
              SubConsumer::SymlinkFileTarget {
                link_dir,
                link_path,
              } => {
                if initial {
                  if let Some(dw) = self.dirs.get_mut(link_dir) {
                    dw.record_observed_dir_time(crate::time::FileTime::from_safe_time(mtime));
                  }
                  followups.push(DirEvent::DirChanged {
                    dir: link_dir,
                    item: link_path,
                    safe_time: mtime,
                    initial: true,
                    kind: ChangeKind::Change,
                  });
                } else {
                  self.forward_symlink_target_event(
                    link_dir,
                    &link_path,
                    raw_mtime,
                    &mut followups,
                  );
                }
              }
              SubConsumer::ExternalDir { .. } | SubConsumer::NestedChild { .. } => {}
            }
          }
        }

        DirEvent::EntryRemoved { dir, entry } => {
          let Some(sub_ids) = self
            .dirs
            .get(dir)
            .and_then(|dw| dw.entry_subs.get(&entry))
            .cloned()
          else {
            continue;
          };
          for sub_id in sub_ids {
            let Some(sub) = self.subs.get(sub_id).cloned() else {
              continue;
            };
            if !sub.is_active() {
              continue;
            }
            match sub.consumer {
              SubConsumer::ExternalEntry { logical, .. } => {
                followups.push(DirEvent::LogicalEntry {
                  path: logical.into_interned(),
                  kind: FsEventKind::Remove,
                  initial: false,
                });
              }
              SubConsumer::ParentGuard { child_dir } => {
                if self.follow_symlinks {
                  dirty_affected_paths.push(entry.clone());
                }
                let mut effects = Vec::new();
                if let Some(child_dw) = self.dirs.get_mut(child_dir)
                  && child_dw.exists
                {
                  child_dw.on_directory_removed(true, &mut followups, &mut effects);
                }
                self.apply_effects(effects);
              }
              SubConsumer::SymlinkFileTarget {
                link_dir,
                link_path,
              } => {
                self.forward_symlink_target_event(link_dir, &link_path, None, &mut followups);
              }
              SubConsumer::ExternalDir { .. } | SubConsumer::NestedChild { .. } => {}
            }
          }
        }

        DirEvent::LogicalEntry {
          path,
          kind,
          initial,
        } => {
          if initial {
            recovered.push(path.clone(), kind);
          } else {
            raw.push(path.clone(), kind);
          }
          dependencies.push(path, kind);
        }

        DirEvent::EntryInitialMissing { dir, entry } => {
          let Some(sub_ids) = self
            .dirs
            .get(dir)
            .and_then(|dw| dw.entry_subs.get(&entry))
            .cloned()
          else {
            continue;
          };
          let mut notify_dir_remove = false;
          for sub_id in sub_ids {
            let Some(sub) = self.subs.get(sub_id).cloned() else {
              continue;
            };
            if !sub.is_active() || self.dirs[dir].scan.last_scan_finished_at() < sub.start_time {
              continue;
            }
            match sub.consumer {
              SubConsumer::ExternalEntry {
                kind: ek,
                logical,
                suppress_initial_missing,
              } => {
                if matches!(ek, ExternalEntryKind::Missing)
                  || suppress_initial_missing
                  || self.has_exact_logical_missing(&logical)
                {
                  continue;
                }
                if std::fs::symlink_metadata(os_dir_path(&entry).as_ref()).is_ok() {
                  back_on_disk.push((dir, entry.clone()));
                  followups.push(DirEvent::LogicalEntry {
                    path: logical.into_interned(),
                    kind: FsEventKind::Change,
                    initial: false,
                  });
                } else {
                  notify_dir_remove |= logical.as_interned() == &entry;
                  followups.push(DirEvent::LogicalEntry {
                    path: logical.into_interned(),
                    kind: FsEventKind::Remove,
                    initial: false,
                  });
                }
              }
              SubConsumer::SymlinkFileTarget {
                link_dir,
                link_path,
              } => {
                if std::fs::symlink_metadata(os_dir_path(&entry).as_ref()).is_ok() {
                  back_on_disk.push((dir, entry.clone()));
                } else {
                  self.forward_symlink_target_event(link_dir, &link_path, None, &mut followups);
                }
              }
              SubConsumer::ParentGuard { .. }
              | SubConsumer::ExternalDir { .. }
              | SubConsumer::NestedChild { .. } => {}
            }
          }
          if notify_dir_remove && self.dirs.get(dir).is_some_and(|dw| dw.exists) {
            followups.push(DirEvent::DirChanged {
              dir,
              item: entry,
              safe_time: current_time(),
              initial: true,
              kind: ChangeKind::Unlink,
            });
          }
        }

        DirEvent::DirChanged {
          dir,
          item,
          safe_time,
          initial,
          kind,
        } => {
          prop_queue.clear();
          prop_visited.clear();
          prop_queue.push_back((dir, item, initial));
          prop_visited.insert((dir, initial));
          while let Some((cur_dir, cur_item, cur_initial)) = prop_queue.pop_front() {
            let Some(self_subs) = self.dirs.get_mut(cur_dir).map(|dw| {
              if !cur_initial {
                dw.mark_watch_event(safe_time);
              }
              dw.self_subs.clone()
            }) else {
              continue;
            };
            for sub_id in self_subs {
              let Some(sub) = self.subs.get(sub_id).cloned() else {
                continue;
              };
              if !sub.is_active() || (cur_initial && safe_time < sub.start_time) {
                continue;
              }
              match sub.consumer {
                SubConsumer::ExternalDir { logical, .. } => {
                  let dep = logical.into_interned();
                  dependencies.push(dep, FsEventKind::Change);
                  if matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
                    if !cur_initial {
                      raw.push(cur_item.clone(), RawEventKind::ContextRemove);
                    }
                  } else {
                    let raw_kind = change_to_fs_kind(kind, cur_initial);
                    if cur_initial {
                      recovered.push(cur_item.clone(), raw_kind);
                    } else {
                      raw.push(cur_item.clone(), raw_kind);
                    }
                  }
                }
                SubConsumer::NestedChild {
                  parent_dir,
                  entry_path,
                  appeared,
                } => {
                  if cur_initial && sub.start_time == 1 && cur_item == entry_path {
                    continue;
                  }
                  let next_initial = cur_initial && !appeared;
                  if prop_visited.insert((parent_dir, next_initial)) {
                    prop_queue.push_back((parent_dir, cur_item.clone(), next_initial));
                  }
                }
                SubConsumer::ExternalEntry { .. }
                | SubConsumer::ParentGuard { .. }
                | SubConsumer::SymlinkFileTarget { .. } => {}
              }
            }
          }
        }

        DirEvent::DirRemoved { dir } | DirEvent::DirInitialMissing { dir } => {
          let is_initial = matches!(ev, DirEvent::DirInitialMissing { .. });
          let Some((exists, finished_at, self_subs, dir_path)) = self.dirs.get(dir).map(|dw| {
            (
              dw.exists,
              dw.scan.last_scan_finished_at(),
              dw.self_subs.clone(),
              dw.path.clone(),
            )
          }) else {
            continue;
          };
          if is_initial && exists {
            continue;
          }
          if !is_initial {
            // A directly watched child reports its own removal and its parent's invalidation together.
            let directly_watched = self.dirs[dir].has_external_sub(&self.subs);
            for &sub_id in &self_subs {
              let Some(sub) = self.subs.get(sub_id) else {
                continue;
              };
              if !sub.is_active() {
                continue;
              }
              if let SubConsumer::NestedChild {
                parent_dir,
                entry_path,
                ..
              } = &sub.consumer
                && self.dirs.get(*parent_dir).is_some_and(|p| {
                  p.exists && (directly_watched || !p.active_stats.contains_key(entry_path))
                })
              {
                followups.push(DirEvent::DirChanged {
                  dir: *parent_dir,
                  item: entry_path.clone(),
                  safe_time: current_time(),
                  initial: false,
                  kind: ChangeKind::UnlinkDir,
                });
              }
            }
          }
          let mut emitted_initial_missing = false;
          for sub_id in self_subs {
            let Some(sub) = self.subs.get(sub_id).cloned() else {
              continue;
            };
            if !sub.is_active() {
              continue;
            }
            if is_initial && finished_at < sub.start_time {
              continue;
            }
            if let SubConsumer::ExternalDir {
              logical,
              suppress_initial_missing,
            } = sub.consumer
            {
              if is_initial
                && (suppress_initial_missing || self.has_normalized_logical_missing(&logical))
              {
                continue;
              }
              if is_initial && logical.normalized_dir() == dir_path {
                emitted_initial_missing = true;
              }
              let p = logical.into_interned();
              dependencies.push(p.clone(), FsEventKind::Remove);
              raw.push(p, FsEventKind::Remove);
            }
          }
          if is_initial && emitted_initial_missing && self.dirs.contains_key(dir) {
            let mut ancestor_notify: Option<DirId> = None;
            for ancestor in dir_path.ancestors().skip(1) {
              let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
              if let Some(&ancestor_id) = self.dir_by_path.get(&ancestor_norm)
                && let Some(ancestor_dw) = self.dirs.get(ancestor_id)
                && ancestor_dw.exists
                && ancestor_dw.nested_watching
                && self.has_existing_ancestor_external_dir(ancestor_id)
              {
                ancestor_notify = Some(ancestor_id);
                break;
              }
            }
            if let Some(ancestor_id) = ancestor_notify {
              followups.push(DirEvent::DirChanged {
                dir: ancestor_id,
                item: dir_path,
                safe_time: current_time().max(finished_at),
                initial: true,
                kind: ChangeKind::Unlink,
              });
            }
          }
        }
      }
      prepend_followups(&mut self.dispatch_queue, followups);
    }

    for (dir, entry) in back_on_disk {
      self.request_live_entry_stat(dir, entry, true);
    }

    for logical in dirty_symlink_logicals {
      self.mark_dirty_file_or_missing_rebind(&logical);
    }

    for changed_path in dirty_affected_paths {
      self.mark_dirty_rebinds_under(&changed_path);
    }

    let deps = dependencies.into_vec();
    let raw_events = raw.into_vec();
    let recovered_events = recovered.into_vec();
    if deps.is_empty() && raw_events.is_empty() && recovered_events.is_empty() {
      None
    } else {
      Some(ResolvedEvents {
        dependencies: deps,
        raw: raw_events,
        recovered: recovered_events,
      })
    }
  }

  fn forward_symlink_target_event(
    &mut self,
    link_dir: DirId,
    link_path: &InternedPath,
    mtime: Option<SystemTime>,
    followups: &mut Vec<DirEvent>,
  ) {
    if let Some(dw) = self.dirs.get_mut(link_dir) {
      dw.apply_symlink_target_event(link_path, mtime, followups);
    }
  }
}
