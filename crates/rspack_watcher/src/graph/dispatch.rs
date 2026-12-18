use std::{collections::VecDeque, sync::Arc, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::{fx_hash::FxHashSet, time::current_time};

use super::{
  engine::WatcherEngine,
  messages::EngineMsg,
  types::{
    ChangeKind, DirEvent, DirId, ExternalEntryKind, LogicalKind, ResolvedTargets, SubConsumer,
  },
};
use crate::{
  EventBatch, FsEvent, FsEventKind, IgnoredMatcher, ResolvedEvents,
  link_resolver::LinkResolver,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
};

#[derive(Default)]
struct UniqueBatch {
  items: EventBatch,
  seen: InternedPathSet,
}

impl UniqueBatch {
  fn push(&mut self, path: InternedPath, kind: FsEventKind) {
    if self.seen.insert(path.clone()) {
      self.items.push(FsEvent { path, kind });
    } else if kind == FsEventKind::Remove
      && let Some(existing) = self.items.iter_mut().find(|ev| ev.path == path)
    {
      existing.kind = FsEventKind::Remove;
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

impl WatcherEngine {
  /// Iterative trampoline draining `attach_notices` and `dispatch_queue` along
  /// `Subscription` edges without recursive mutable borrows.
  pub(crate) fn drain_dispatch(&mut self) -> Option<ResolvedEvents> {
    let mut dependencies = UniqueBatch::default();
    let mut raw = UniqueBatch::default();
    let mut recovered = UniqueBatch::default();
    let mut context_removal: Option<InternedPath> = None;
    let mut prop_queue = VecDeque::<(DirId, bool)>::new();
    let mut prop_visited = FxHashSet::<(DirId, bool)>::default();
    let mut back_on_disk = Vec::<(DirId, InternedPath)>::new();
    let mut pending_rebinds = Vec::<(LogicalKind, LogicalPath)>::new();
    let mut pending_missing_dirs = Vec::<(LogicalPath, InternedPath)>::new();
    let mut pending_close_subs = Vec::new();

    for notice in std::mem::take(&mut self.attach_notices) {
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
              || self.logical_missing.contains_key(&logical)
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
            if suppress_initial_missing || self.logical_missing.contains_key(&logical) {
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
          appeared,
          ..
        } => {
          self.dispatch_queue.push_back(DirEvent::DirChanged {
            dir: parent_dir,
            item: notice.item,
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

    while let Some(ev) = self.dispatch_queue.pop_front() {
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
                let fs_kind = if matches!(ek, ExternalEntryKind::FileHop | ExternalEntryKind::DirHop)
                {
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
                if initial {
                  recovered.push(p.clone(), fs_kind);
                } else {
                  raw.push(p.clone(), fs_kind);
                }
                dependencies.push(p, fs_kind);
              }
              SubConsumer::ParentGuard { child_dir } => {
                self.recover_directory(child_dir, mtime);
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
                || self.logical_missing.contains_key(&logical)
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
          prop_queue.push_back((dir, initial));
          prop_visited.insert((dir, initial));
          while let Some((cur_dir, cur_initial)) = prop_queue.pop_front() {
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
              && !self.logical_missing.is_empty()
            {
              for ancestor in dir_path.ancestors() {
                let ancestor_path = InternedPath::from(ancestor);
                let norm_p = normalize_dir_path(&ancestor_path);
                for cand_p in std::iter::once(ancestor_path.clone())
                  .chain((norm_p != ancestor_path).then_some(norm_p))
                {
                  let cand = LogicalPath::new(cand_p);
                  if let Some(slot) = self.logical_missing.get(&cand)
                    && slot
                      .target_sub
                      .is_some_and(|sid| self.subs.get(sid).is_some_and(|s| !s.closed))
                  {
                    let p = cand.into_interned();
                    dependencies.push(p, FsEventKind::Change);
                    raw.push(item.clone(), FsEventKind::Change);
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
                      context_removal = Some(item.clone());
                    }
                  } else {
                    let raw_kind = change_to_fs_kind(kind, cur_initial);
                    if cur_initial {
                      recovered.push(item.clone(), raw_kind);
                    } else {
                      raw.push(item.clone(), raw_kind);
                    }
                  }
                }
                SubConsumer::MissingDir { logical } => {
                  if !cur_initial && !matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
                    dependencies.push(logical.into_interned(), FsEventKind::Change);
                    raw.push(item.clone(), FsEventKind::Change);
                  }
                }
                SubConsumer::NestedChild {
                  parent_dir,
                  appeared,
                  ..
                } => {
                  let next_initial = cur_initial && !appeared;
                  if prop_visited.insert((parent_dir, next_initial)) {
                    prop_queue.push_back((parent_dir, next_initial));
                  }
                }
                _ => {}
              }
            }
          }
        }

        DirEvent::DirRemoved { dir } | DirEvent::DirInitialMissing { dir } => {
          let is_initial = matches!(ev, DirEvent::DirInitialMissing { .. });
          let Some((finished_at, self_subs)) = self
            .dirs
            .get(dir)
            .map(|dw| (dw.scan.initial_finished_at(), dw.self_subs.clone()))
          else {
            continue;
          };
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
                has_existing_ancestor_context = true;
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
              if is_initial
                && (suppress_initial_missing || self.logical_missing.contains_key(&logical))
              {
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
          if is_initial && emitted_initial_missing && let Some(dw) = self.dirs.get(dir) {
            let dir_path = dw.path.clone();
            let mut ancestor_notify: Option<DirId> = None;
            for ancestor in dir_path.ancestors().skip(1) {
              let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
              if let Some(&ancestor_id) = self.dir_by_path.get(&ancestor_norm)
                && let Some(ancestor_dw) = self.dirs.get(ancestor_id)
                && ancestor_dw.exists
                && ancestor_dw.nested_watching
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

    let deps = dependencies.into_vec();
    let raw_events = raw.into_vec();
    let recovered_events = recovered.into_vec();
    if deps.is_empty() && raw_events.is_empty() && recovered_events.is_empty() && context_removal.is_none() {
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

  pub(crate) fn spawn_logical_rebind(&mut self, kind: LogicalKind, logical: LogicalPath) {
    if !self.follow_symlinks || self.closed {
      return;
    }
    let Some(entry) = self.logical_map_mut(kind).get_mut(&logical) else {
      return;
    };
    entry.rebind_seq += 1;
    let seq = entry.rebind_seq;
    let path = logical.as_interned().clone();
    let ignored = Arc::clone(&self.ignored);
    let tx = self.engine_tx.clone();
    let is_dir = kind == LogicalKind::Directory;
    let logical_for_classify = logical.clone();

    tokio::spawn(async move {
      let (resolved_paths, link_state) = tokio::task::spawn_blocking(move || {
        let resolved = LinkResolver::default().resolve(&path);
        let state = if is_dir {
          None
        } else {
          super::watch_batch::FileLinkState::classify(&logical_for_classify, &resolved)
        };
        (resolved, state)
      })
      .await
      .unwrap_or_else(|_| (Arc::from([logical.as_interned().clone()]), None));
      let mut resolved = filter_resolved_targets(&logical, is_dir, &resolved_paths, &ignored).await;
      if matches!(link_state, Some(super::watch_batch::FileLinkState::Unreachable)) {
        resolved.target = None;
        resolved.unreachable = true;
      }
      tx.send(EngineMsg::LogicalRebindDone {
        kind,
        logical,
        seq,
        resolved,
      });
    });
  }
}

pub(crate) async fn filter_resolved_targets(
  logical: &LogicalPath,
  is_directory: bool,
  resolved: &[InternedPath],
  ignored: &IgnoredMatcher,
) -> ResolvedTargets {
  let accepted_logical = if is_directory {
    logical.normalized_dir()
  } else {
    logical.as_interned().clone()
  };

  let mut target = None;
  let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
  for (idx, inner) in resolved.iter().enumerate() {
    let inner_norm = if is_directory && idx == 0 {
      normalize_dir_path(inner)
    } else {
      inner.clone()
    };
    let accepted = inner_norm == accepted_logical
      || ignored.is_none()
      || !ignored.is_ignored(inner_norm.as_str()).await;
    if accepted {
      if idx == 0 {
        target = Some(inner_norm);
      } else {
        hops.push(inner_norm);
      }
    }
  }
  ResolvedTargets {
    target,
    hops,
    unreachable: false,
  }
}
