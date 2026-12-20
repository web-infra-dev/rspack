use std::{collections::VecDeque, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::{fx_hash::FxHashSet, time::current_time};

use super::{
  engine::WatcherEngine,
  types::{ChangeKind, DirEvent, DirId, ExternalEntryKind, LogicalKind, SubConsumer},
};
use crate::{
  EventBatch, FsEvent, FsEventKind, ResolvedEvents,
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
      if kind == FsEventKind::Remove {
        self.items[idx].kind = FsEventKind::Remove;
      }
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

fn change_to_fs_kind(kind: ChangeKind, initial: bool) -> FsEventKind {
  if initial {
    return FsEventKind::Change;
  }
  match kind {
    ChangeKind::Add | ChangeKind::AddDir => FsEventKind::Create,
    ChangeKind::Change => FsEventKind::Change,
    ChangeKind::Unlink | ChangeKind::UnlinkDir => FsEventKind::Remove,
  }
}

fn remap_child_item(
  item: &InternedPath,
  child_dir_path: &InternedPath,
  entry_path: &InternedPath,
) -> InternedPath {
  if child_dir_path == entry_path {
    return item.clone();
  }
  if item == child_dir_path {
    return entry_path.clone();
  }
  if let Ok(rel) = item.as_path().strip_prefix(child_dir_path.as_path())
    && !rel.as_str().is_empty()
  {
    return InternedPath::from(entry_path.join(rel));
  }
  item.clone()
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
        if sub.closed {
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
    let mut dependencies = UniqueBatch::default();
    let mut raw = UniqueBatch::default();
    let mut recovered = UniqueBatch::default();
    let mut context_removal: Option<InternedPath> = None;
    let mut prop_queue = VecDeque::<(DirId, InternedPath, bool)>::new();
    let mut prop_visited = FxHashSet::<(DirId, bool)>::default();
    let mut back_on_disk = Vec::<(DirId, InternedPath)>::new();
    let mut pending_rebinds = Vec::<(LogicalKind, LogicalPath)>::new();
    let mut pending_affected_paths = Vec::<InternedPath>::new();
    let mut pending_missing_dirs = Vec::<(LogicalPath, InternedPath)>::new();
    let mut pending_close_subs = Vec::new();

    let attach_notices = if self.active_watch_batch.is_some() {
      Vec::new()
    } else {
      std::mem::take(&mut self.attach_notices)
    };
    for notice in attach_notices {
      let Some(sub) = self.subs.get(notice.sub_id).cloned() else {
        continue;
      };
      if sub.closed {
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
              || self.has_logical_missing(&logical)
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
            if suppress_initial_missing || self.has_logical_missing(&logical) {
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
          let remapped = self.dirs.get(sub.dir).map_or_else(
            || notice.item.clone(),
            |dw| remap_child_item(&notice.item, &dw.path, &entry_path),
          );
          self.dispatch_queue.push_back(DirEvent::DirChanged {
            dir: parent_dir,
            item: remapped,
            safe_time: notice.safe_time,
            initial: !appeared,
            kind: notice.kind,
          });
        }
        SubConsumer::ParentGuard { .. }
        | SubConsumer::SymlinkFileTarget { .. }
        | SubConsumer::MissingDir { .. } => {}
      }
    }

    let mut deferred_initial_missing = Vec::new();
    while let Some(ev) = self.dispatch_queue.pop_front() {
      if self.active_watch_batch.is_some()
        && matches!(
          ev,
          DirEvent::EntryInitialMissing { .. } | DirEvent::DirInitialMissing { .. }
        )
      {
        deferred_initial_missing.push(ev);
        continue;
      }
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
            if sub.closed || (initial && mtime < sub.start_time) {
              continue;
            }
            match sub.consumer {
              SubConsumer::ExternalEntry {
                kind: ek, logical, ..
              } => {
                if ek == ExternalEntryKind::Missing
                  && crate::time::probe_directory(os_dir_path(&entry).as_ref()).0
                  && self
                    .logical_missing
                    .get(&logical)
                    .is_some_and(|slot| slot.missing_dir_sub.is_none())
                {
                  pending_missing_dirs.push((logical.clone(), normalize_dir_path(&entry)));
                }
                if self.follow_symlinks
                  && is_symlink
                  && matches!(ek, ExternalEntryKind::File | ExternalEntryKind::Missing)
                {
                  self.collect_file_or_missing_rebind(&logical, &mut pending_rebinds);
                }
                let fs_kind =
                  if matches!(ek, ExternalEntryKind::FileHop | ExternalEntryKind::DirHop) {
                    if ek == ExternalEntryKind::DirHop {
                      pending_rebinds.push((LogicalKind::Directory, logical.clone()));
                    } else {
                      self.collect_file_or_missing_rebind(&logical, &mut pending_rebinds);
                    }
                    FsEventKind::Change
                  } else {
                    change_to_fs_kind(kind, initial)
                  };
                let p = logical.into_interned();
                if let Some(m) = raw_mtime
                  && let Some(dw) = self.dirs.get_mut(dir)
                  && dw.directories.contains_key(&normalize_dir_path(&entry))
                {
                  dw.record_reported_present(&entry, m, true);
                }
                if initial {
                  recovered.push(p.clone(), fs_kind);
                } else {
                  raw.push(p.clone(), fs_kind);
                }
                dependencies.push(p, fs_kind);
              }
              SubConsumer::ParentGuard { child_dir } => {
                if self.follow_symlinks {
                  pending_affected_paths.push(entry.clone());
                }
                if !self.dirs.get(child_dir).is_some_and(|dw| dw.unreadable) {
                  self.recover_directory(child_dir, mtime);
                }
              }
              SubConsumer::SymlinkFileTarget {
                link_dir,
                link_path,
              } => {
                if !initial {
                  self.forward_symlink_target_event(link_dir, &link_path, raw_mtime);
                }
              }
              SubConsumer::ExternalDir { .. }
              | SubConsumer::MissingDir { .. }
              | SubConsumer::NestedChild { .. } => {}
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
            if sub.closed {
              continue;
            }
            match sub.consumer {
              SubConsumer::ExternalEntry {
                kind: ek, logical, ..
              } => {
                if ek == ExternalEntryKind::Missing
                  && let Some(sub) = self
                    .logical_missing
                    .get_mut(&logical)
                    .and_then(|slot| slot.missing_dir_sub.take())
                {
                  pending_close_subs.push(sub);
                }
                if ek == ExternalEntryKind::DirHop {
                  pending_rebinds.push((LogicalKind::Directory, logical.clone()));
                } else if ek == ExternalEntryKind::FileHop {
                  self.collect_file_or_missing_rebind(&logical, &mut pending_rebinds);
                }
                let p = logical.into_interned();
                dependencies.push(p.clone(), FsEventKind::Remove);
                raw.push(p, FsEventKind::Remove);
              }
              SubConsumer::ParentGuard { child_dir } => {
                if self.follow_symlinks {
                  pending_affected_paths.push(entry.clone());
                }
                let mut events = Vec::new();
                let mut effects = Vec::new();
                if let Some(child_dw) = self.dirs.get_mut(child_dir) {
                  child_dw.on_directory_removed(true, &mut events, &mut effects);
                }
                self.dispatch_queue.extend(events);
                self.apply_effects(effects);
              }
              SubConsumer::SymlinkFileTarget {
                link_dir,
                link_path,
              } => {
                self.forward_symlink_target_event(link_dir, &link_path, None);
              }
              SubConsumer::ExternalDir { .. }
              | SubConsumer::MissingDir { .. }
              | SubConsumer::NestedChild { .. } => {}
            }
          }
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
            if sub.closed || self.dirs[dir].scan.initial_finished_at() < sub.start_time {
              continue;
            }
            if let SubConsumer::ExternalEntry {
              kind: ek,
              logical,
              suppress_initial_missing,
            } = sub.consumer
            {
              if matches!(ek, ExternalEntryKind::Missing)
                || suppress_initial_missing
                || self.has_logical_missing(&logical)
              {
                continue;
              }
              if std::fs::symlink_metadata(os_dir_path(&entry).as_ref()).is_ok() {
                back_on_disk.push((dir, entry.clone()));
                let p = logical.into_interned();
                dependencies.push(p.clone(), FsEventKind::Change);
                raw.push(p, FsEventKind::Change);
              } else {
                notify_dir_remove = true;
                let p = logical.into_interned();
                dependencies.push(p.clone(), FsEventKind::Remove);
                raw.push(p, FsEventKind::Remove);
              }
            }
          }
          if notify_dir_remove && self.dirs.get(dir).is_some_and(|dw| dw.exists) {
            self.dispatch_queue.push_back(DirEvent::DirChanged {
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
            let Some((dir_path, dir_exists, self_subs)) = self.dirs.get_mut(cur_dir).map(|dw| {
              if !cur_initial {
                dw.mark_watch_event(safe_time);
              }
              (dw.path.clone(), dw.exists, dw.self_subs.clone())
            }) else {
              continue;
            };
            if !cur_initial
              && dir_exists
              && !matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir)
              && !self.logical_missing_by_norm.is_empty()
            {
              for ancestor in dir_path.ancestors() {
                let norm_p = normalize_dir_path(&InternedPath::from(ancestor));
                if let Some(logicals) = self.logical_missing_by_norm.get(&norm_p) {
                  for cand in logicals {
                    if let Some(slot) = self.logical_missing.get(cand)
                      && slot
                        .target_sub
                        .is_some_and(|sid| self.subs.get(sid).is_some_and(|s| !s.closed))
                    {
                      dependencies.push(cand.as_interned().clone(), FsEventKind::Change);
                      raw.push(cur_item.clone(), FsEventKind::Change);
                    }
                  }
                }
              }
            }
            for sub_id in self_subs {
              let Some(sub) = self.subs.get(sub_id).cloned() else {
                continue;
              };
              if sub.closed || (cur_initial && safe_time < sub.start_time) {
                continue;
              }
              match sub.consumer {
                SubConsumer::ExternalDir { logical, .. } => {
                  let dep = logical.into_interned();
                  dependencies.push(dep, FsEventKind::Change);
                  if matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
                    if !cur_initial && context_removal.is_none() {
                      context_removal = Some(cur_item.clone());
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
                SubConsumer::MissingDir { logical } => {
                  if !cur_initial && !matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
                    dependencies.push(logical.into_interned(), FsEventKind::Change);
                    raw.push(cur_item.clone(), FsEventKind::Change);
                  }
                }
                SubConsumer::NestedChild {
                  parent_dir,
                  entry_path,
                  appeared,
                } => {
                  let next_initial = cur_initial && !appeared;
                  if prop_visited.insert((parent_dir, next_initial)) {
                    let next_item = remap_child_item(&cur_item, &dir_path, &entry_path);
                    prop_queue.push_back((parent_dir, next_item, next_initial));
                  }
                }
                _ => {}
              }
            }
          }
        }

        DirEvent::DirRemoved { dir } | DirEvent::DirInitialMissing { dir } => {
          let is_initial = matches!(ev, DirEvent::DirInitialMissing { .. });
          let Some((exists, finished_at, self_subs)) = self.dirs.get(dir).map(|dw| {
            (
              dw.exists,
              dw.scan.initial_finished_at(),
              dw.self_subs.clone(),
            )
          }) else {
            continue;
          };
          if is_initial && exists {
            continue;
          }
          let mut has_existing_ancestor_context = false;
          if !is_initial {
            for &sub_id in &self_subs {
              let Some(sub) = self.subs.get(sub_id) else {
                continue;
              };
              if sub.closed {
                continue;
              }
              if let SubConsumer::NestedChild {
                parent_dir,
                entry_path,
                ..
              } = &sub.consumer
                && self.dirs.get(*parent_dir).is_some_and(|p| p.exists)
              {
                if self.has_existing_ancestor_external_dir(*parent_dir) {
                  has_existing_ancestor_context = true;
                }
                self.dispatch_queue.push_back(DirEvent::DirChanged {
                  dir: *parent_dir,
                  item: entry_path.clone(),
                  safe_time: current_time(),
                  initial: false,
                  kind: ChangeKind::UnlinkDir,
                });
              }
            }
            if !has_existing_ancestor_context {
              let dir_path = self.dirs[dir].path.clone();
              for ancestor in dir_path.ancestors().skip(1) {
                let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
                if let Some(&ancestor_id) = self.dir_by_path.get(&ancestor_norm)
                  && let Some(ancestor_dw) = self.dirs.get(ancestor_id)
                  && ancestor_dw.exists
                  && ancestor_dw.nested_watching
                  && ancestor_dw.has_external_sub(&self.subs)
                {
                  has_existing_ancestor_context = true;
                  break;
                }
              }
            }
          }
          let mut emitted_initial_missing = false;
          for sub_id in self_subs {
            let Some(sub) = self.subs.get(sub_id).cloned() else {
              continue;
            };
            if sub.closed {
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
              if is_initial && (suppress_initial_missing || self.has_logical_missing(&logical)) {
                continue;
              }
              if has_existing_ancestor_context {
                continue;
              }
              if is_initial {
                emitted_initial_missing = true;
              }
              let p = logical.into_interned();
              dependencies.push(p.clone(), FsEventKind::Remove);
              raw.push(p, FsEventKind::Remove);
            }
          }
          if is_initial
            && emitted_initial_missing
            && let Some(dw) = self.dirs.get(dir)
          {
            let dir_path = dw.path.clone();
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
              self.dispatch_queue.push_back(DirEvent::DirChanged {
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
    }
    self.dispatch_queue.extend(deferred_initial_missing);

    for (dir, entry) in back_on_disk {
      self.request_live_entry_stat(dir, entry, true);
    }

    for sub in pending_close_subs {
      self.close_sub(sub);
    }

    for (logical, target_dir) in pending_missing_dirs {
      let already = self
        .logical_missing
        .get(&logical)
        .is_some_and(|slot| slot.missing_dir_sub.is_some());
      if !already && self.logical_missing.contains_key(&logical) {
        let sub = self.watch_dir(
          &target_dir,
          current_time(),
          u32::MAX,
          SubConsumer::MissingDir {
            logical: logical.clone(),
          },
          false,
        );
        if let Some(slot) = self.logical_missing.get_mut(&logical) {
          slot.missing_dir_sub = Some(sub);
        } else {
          self.close_sub(sub);
        }
      }
    }

    for (kind, logical) in pending_rebinds {
      self.spawn_logical_rebind(kind, logical);
    }

    for changed_path in pending_affected_paths {
      self.rebind_affected_logicals(&changed_path);
    }

    let deps = dependencies.into_vec();
    let raw_events = raw.into_vec();
    let recovered_events = recovered.into_vec();
    if deps.is_empty()
      && raw_events.is_empty()
      && recovered_events.is_empty()
      && context_removal.is_none()
    {
      None
    } else {
      Some(ResolvedEvents {
        dependencies: deps,
        raw: raw_events,
        recovered: recovered_events,
        context_removal,
      })
    }
  }

  fn forward_symlink_target_event(
    &mut self,
    link_dir: DirId,
    link_path: &InternedPath,
    mtime: Option<SystemTime>,
  ) {
    let mut events = Vec::new();
    if let Some(dw) = self.dirs.get_mut(link_dir) {
      dw.apply_symlink_target_event(link_path, mtime, &mut events);
    }
    self.dispatch_queue.extend(events);
  }

  fn collect_file_or_missing_rebind(
    &self,
    logical: &LogicalPath,
    out: &mut Vec<(LogicalKind, LogicalPath)>,
  ) {
    if self.logical_files.contains_key(logical) {
      out.push((LogicalKind::File, logical.clone()));
    }
    if self.logical_missing.contains_key(logical) {
      out.push((LogicalKind::Missing, logical.clone()));
    }
  }
}
