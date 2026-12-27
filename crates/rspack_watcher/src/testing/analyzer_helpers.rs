use std::{sync::Arc, time::SystemTime};

use rspack_paths::InternedPath;
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::current_time,
};
use tokio::sync::mpsc::unbounded_channel;

use crate::{
  FsEvent, FsEventKind, RawEvent, RawEventKind, ResolvedEvents,
  graph::{
    AttachNotice, ChangeKind, ChildDirState, DirId, ExternalEntryKind, LogicalKind, SubConsumer,
    SubId, SubTarget, WatcherEngine, actor::handle_scan_completed, messages::EngineMsg,
  },
  link_resolver::LinkResolver,
  paths::os_dir_path,
  scan::{
    ScanMode,
    pipeline::{ScanRequest, run_directory_scan},
  },
  time::{disk_mtime, probe_directory},
};

pub(super) fn trigger_folder_create_scan(
  engine: &mut WatcherEngine,
  event_paths: &[InternedPath],
) -> bool {
  let mut handled = false;
  for p in event_paths {
    let Some(&dir_id) = engine.dir_by_path.get(p) else {
      continue;
    };
    let mut dep_paths = Vec::new();
    for &sub_id in &engine.dirs[dir_id].self_subs {
      if let Some(sub) = engine.subs.get(sub_id)
        && sub.is_active()
        && let SubConsumer::ExternalDir { logical, .. } = &sub.consumer
      {
        dep_paths.push(logical.clone().into_interned());
      }
    }
    if dep_paths.is_empty() {
      continue;
    }
    handled = true;
    let dw = &mut engine.dirs[dir_id];
    let scan_id = dw.scan.begin();
    let req = ScanRequest {
      dir_id,
      dir_path: dw.path.clone(),
      scan_id,
      mode: ScanMode::Incremental,
      nested_watching: dw.nested_watching,
      watched_entries: dw.watched_entry_paths(),
      real_chain: dw.real_chain.clone(),
    };
    let ignored = std::sync::Arc::clone(&engine.ignored);
    let follow_symlinks = engine.follow_symlinks;
    let cancel = engine.scan_scheduler.cancel_signal();
    let tx = engine.engine_tx.clone();
    let dir_p = p.clone();
    tokio::spawn(async move {
      let completed = run_directory_scan(req, ignored, follow_symlinks, false, cancel).await;
      tx.send(EngineMsg::InspectMut(Box::new(move |engine| {
        let mut on_err = |_| {};
        let had_symlinks: FxHashSet<InternedPath> = engine
          .dirs
          .get(dir_id)
          .map_or_default(|d| d.symlink_file_targets.keys().cloned().collect());
        let resolved_tx = engine.resolved_tx.clone();
        let (cap_tx, mut cap_rx) = unbounded_channel();
        engine.resolved_tx = cap_tx;
        handle_scan_completed(completed, engine, &mut on_err);
        engine.resolved_tx = resolved_tx;

        let mut deps = Vec::new();
        let mut raw = vec![RawEvent {
          path: dir_p.clone(),
          kind: RawEventKind::Create,
        }];
        for dep in &dep_paths {
          deps.push(FsEvent {
            path: dep.clone(),
            kind: FsEventKind::Create,
          });
        }
        while let Ok(batch) = cap_rx.try_recv() {
          for d in batch.dependencies {
            if !deps.iter().any(|x| x.path == d.path && x.kind == d.kind) {
              deps.push(d);
            }
          }
          for mut r in batch.raw {
            if r.kind == RawEventKind::Create && had_symlinks.contains(&r.path) {
              r.kind = RawEventKind::Change;
            }
            if r.path != dir_p {
              raw.push(r);
            }
          }
          for r in batch.recovered {
            let kind = if r.kind == FsEventKind::Create && had_symlinks.contains(&r.path) {
              RawEventKind::Change
            } else {
              RawEventKind::from(r.kind)
            };
            if r.path != dir_p {
              raw.push(RawEvent { path: r.path, kind });
            }
          }
        }
        let _ = engine.resolved_tx.send(ResolvedEvents {
          dependencies: deps,
          raw,
          recovered: Vec::new(),
        });
      })));
    });
  }
  handled
}

pub(super) fn recover_appeared_dirs(engine: &mut WatcherEngine) {
  for _ in 0..8 {
    let mut absent: Vec<(usize, DirId)> = engine
      .dirs
      .iter()
      .filter(|(_, dw)| !dw.exists)
      .map(|(id, dw)| (dw.path.as_str().len(), id))
      .collect();
    absent.sort_by_key(|(len, _)| *len);
    let mut recovered_any = false;
    for (_, dir_id) in absent {
      let Some(path) = engine.dirs.get(dir_id).map(|dw| dw.path.clone()) else {
        continue;
      };
      if probe_directory(os_dir_path(&path).as_ref()).0 {
        engine.recover_directory(dir_id, current_time());
        engine.dispatch_queue.clear();
        recovered_any = true;
      }
    }
    if !recovered_any {
      break;
    }
  }
  let _ = engine.event_source.flush_plan();
}

pub(super) fn refresh_missing_and_recover(engine: &mut WatcherEngine, emit_events: bool) {
  let mut existing_ids: Vec<(usize, DirId)> = engine
    .dirs
    .iter()
    .filter(|(_, dw)| dw.exists)
    .map(|(id, dw)| (dw.path.as_str().len(), id))
    .collect();
  existing_ids.sort_by_key(|(len, _)| *len);
  for (_, dir_id) in existing_ids {
    let Some(path) = engine.dirs.get(dir_id).map(|dw| dw.path.clone()) else {
      continue;
    };
    if !probe_directory(os_dir_path(&path).as_ref()).0 {
      let mut events = Vec::new();
      let mut effects = Vec::new();
      if let Some(dw) = engine.dirs.get_mut(dir_id) {
        dw.on_directory_removed(true, &mut events, &mut effects);
      }
      if emit_events {
        engine.dispatch_queue.extend(events);
      }
      engine.apply_effects(effects);
    }
  }

  for _ in 0..8 {
    let mut absent: Vec<(usize, DirId)> = engine
      .dirs
      .iter()
      .filter(|(_, dw)| !dw.exists)
      .map(|(id, dw)| (dw.path.as_str().len(), id))
      .collect();
    absent.sort_by_key(|(len, _)| *len);
    let mut recovered_any = false;
    for (_, dir_id) in absent {
      let Some(path) = engine.dirs.get(dir_id).map(|dw| dw.path.clone()) else {
        continue;
      };
      if probe_directory(os_dir_path(&path).as_ref()).0 {
        engine.recover_directory(dir_id, current_time());
        if !emit_events {
          engine.dispatch_queue.clear();
        }
        recovered_any = true;
      }
    }
    if !recovered_any {
      break;
    }
  }
  let _ = engine.event_source.flush_plan();
}

pub(super) fn refresh_testing_dirs(engine: &mut WatcherEngine) {
  refresh_missing_and_recover(engine, false);
  if engine.follow_symlinks {
    let mut logicals = Vec::new();
    for (kind, map) in [
      (LogicalKind::File, &engine.logical_files),
      (LogicalKind::Directory, &engine.logical_dirs),
      (LogicalKind::Missing, &engine.logical_missing),
    ] {
      for logical in map.keys() {
        logicals.push((kind, logical.clone()));
      }
    }
    let mut resolver = LinkResolver::default();
    let start_ms = current_time();
    if engine.ignored.is_async() {
      let ignored = Arc::clone(&engine.ignored);
      let tx = engine.engine_tx.clone();
      let resolved_list: Vec<_> = logicals
        .into_iter()
        .map(|(kind, logical)| {
          let is_dir = kind == LogicalKind::Directory;
          let resolved = resolver.resolve_detailed(logical.as_interned());
          let unreachable =
            crate::graph::rebind::is_link_target_unreachable(&logical, &resolved, is_dir);
          (kind, logical, resolved.paths, unreachable)
        })
        .collect();
      tokio::spawn(async move {
        let mut updates = Vec::with_capacity(resolved_list.len());
        for (kind, logical, paths, unreachable) in resolved_list {
          let targets = crate::graph::rebind::filter_resolved_targets(
            &logical,
            kind == LogicalKind::Directory,
            &paths,
            unreachable,
            &ignored,
          )
          .await;
          updates.push((kind, logical, targets));
        }
        tx.send(EngineMsg::InspectMut(Box::new(move |engine| {
          let (preexisting_entries, preexisting_dirs) =
            engine.collect_preexisting_external_targets();
          let mut deferred_sub_closes = Vec::new();
          for (kind, logical, targets) in updates {
            engine.commit_rebind_in_batch(
              kind,
              logical,
              targets,
              start_ms,
              &preexisting_entries,
              &preexisting_dirs,
              &mut deferred_sub_closes,
            );
          }
          for sub_id in deferred_sub_closes {
            engine.close_sub(sub_id);
          }
          engine.dispatch_queue.clear();
          engine.attach_notices.clear();
          let _ = engine.event_source.flush_plan();
        })));
      });
    } else {
      let (preexisting_entries, preexisting_dirs) = engine.collect_preexisting_external_targets();
      let mut deferred_sub_closes = Vec::new();
      for (kind, logical) in logicals {
        let is_dir = kind == LogicalKind::Directory;
        let resolved = resolver.resolve_detailed(logical.as_interned());
        let unreachable =
          crate::graph::rebind::is_link_target_unreachable(&logical, &resolved, is_dir);
        let targets = crate::graph::rebind::build_resolved_targets_sync(
          &logical,
          is_dir,
          &resolved.paths,
          unreachable,
          &engine.ignored,
        );
        engine.commit_rebind_in_batch(
          kind,
          logical,
          targets,
          start_ms,
          &preexisting_entries,
          &preexisting_dirs,
          &mut deferred_sub_closes,
        );
      }
      for sub_id in deferred_sub_closes {
        engine.close_sub(sub_id);
      }
    }
  }
  engine.dispatch_queue.clear();
  engine.attach_notices.clear();
  let _ = engine.event_source.flush_plan();
}

pub(super) fn collect_fresh_attach_notices(
  engine: &mut WatcherEngine,
  reported: &FxHashMap<SubId, Option<SystemTime>>,
  start_ms: u64,
) {
  let sub_ids: Vec<_> = engine.subs.keys().collect();
  let mut removals = Vec::new();
  let mut changes = Vec::new();
  for sub_id in sub_ids {
    if reported
      .get(&sub_id)
      .is_some_and(|prev| *prev == current_sub_state(engine, sub_id))
    {
      continue;
    }
    let Some(sub) = engine.subs.get(sub_id).cloned() else {
      continue;
    };
    if !sub.is_active() {
      continue;
    }
    let Some(dw) = engine.dirs.get_mut(sub.dir) else {
      continue;
    };
    if dw.scan.is_initial() {
      continue;
    }
    match &sub.target {
      SubTarget::Entry(target) => {
        let (is_missing, suppress) = match &sub.consumer {
          SubConsumer::ExternalEntry {
            kind,
            suppress_initial_missing,
            ..
          } => (
            *kind == ExternalEntryKind::Missing,
            *suppress_initial_missing,
          ),
          _ => continue,
        };
        if let crate::graph::dir_attach::AttachEntryCheck::Notice(kind, safe_time) =
          dw.check_entry_on_attach(target, start_ms, is_missing, suppress)
        {
          let notice = AttachNotice {
            sub_id,
            item: target.clone(),
            kind,
            safe_time,
          };
          if matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
            removals.push(notice);
          } else {
            changes.push(notice);
          }
        }
      }
      SubTarget::SelfDir { .. } => {
        if !matches!(sub.consumer, SubConsumer::ExternalDir { .. }) {
          continue;
        }
        let dir_mtime = dw.exists.then(|| disk_mtime(&dw.path)).flatten();
        for (item, kind, safe_time) in dw.collect_dir_attach_events(
          start_ms,
          false,
          dir_mtime,
          crate::graph::dir_attach::DirAttachScope::EntriesAndDir,
        ) {
          let notice = AttachNotice {
            sub_id,
            item,
            kind,
            safe_time,
          };
          if matches!(kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
            removals.push(notice);
          } else {
            changes.push(notice);
          }
        }
      }
    }
  }
  engine.attach_notices.extend(removals);
  engine.attach_notices.extend(changes);
}

fn current_sub_state(engine: &WatcherEngine, sub_id: SubId) -> Option<SystemTime> {
  let sub = engine.subs.get(sub_id)?;
  if !sub.is_active() {
    return None;
  }
  let dw = engine.dirs.get(sub.dir)?;
  match &sub.target {
    SubTarget::Entry(target) => dw.files.get(target).and_then(|r| r.time).map(|ft| ft.mtime),
    SubTarget::SelfDir { .. } => dw.observed_dir_time.map(|ft| ft.mtime),
  }
}

pub(super) fn snapshot_reported_states(engine: &WatcherEngine) -> Vec<(SubId, Option<SystemTime>)> {
  engine
    .subs
    .iter()
    .filter(|(_, s)| s.is_active())
    .map(|(id, _)| (id, current_sub_state(engine, id)))
    .collect()
}

pub(super) fn link_nested_external_dirs(engine: &mut WatcherEngine) {
  let candidates: Vec<(DirId, DirId, InternedPath)> = engine
    .dirs
    .iter()
    .filter_map(|(id, dw)| {
      if !dw.exists || !dw.has_external_sub(&engine.subs) {
        return None;
      }
      let parent_path = crate::paths::owner_path(&dw.path)?;
      let &parent_id = engine.dir_by_path.get(&parent_path)?;
      let parent_dw = engine.dirs.get(parent_id)?;
      if !parent_dw.exists || !parent_dw.descends() || parent_dw.directories.contains_key(&dw.path)
      {
        return None;
      }
      Some((parent_id, id, dw.path.clone()))
    })
    .collect();
  for (parent_id, _, child_path) in candidates {
    if let Some(parent_dw) = engine.dirs.get_mut(parent_id) {
      parent_dw.directories.insert(
        child_path.clone(),
        ChildDirState::KnownOnly { real_path: None },
      );
    }
    engine.attach_nested_child(parent_id, child_path.clone(), child_path, None, false);
  }
}
