use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};
use slotmap::{SecondaryMap, SlotMap};

use super::{
  dir_node::{ChildDirState, DirNode},
  engine::WatcherEngine,
  messages::{DirTimeSummary, TimeInfoDraft},
  symlink_scope::compute_scc_safe_times,
  types::{DirId, ExternalEntryKind, SubConsumer, SubId, Subscription},
};
use crate::{
  TimeInfoEntries, TimeInfoEntry,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  time::{FileTime, ReportedBaseline, disk_mtime, fs_accuracy, metadata_mtime, mtime_safe_time},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirDiskState {
  Directory,
  NonDirectoryEntry,
  Absent,
}

enum AbsentDirProbe {
  Directory { mtime: std::time::SystemTime },
  NonDirectoryEntry,
  Absent,
}

fn is_internal_only_dir(dw: &DirNode, subs: &SlotMap<SubId, Subscription>) -> bool {
  if dw
    .self_subs
    .iter()
    .any(|&id| subs.get(id).is_some_and(Subscription::is_active))
  {
    return false;
  }
  dw.entry_subs.values().flatten().all(|&sub_id| {
    subs
      .get(sub_id)
      .is_some_and(|s| !s.is_active() || s.consumer.is_internal())
  })
}

fn is_known_subdir_entry(dw: &DirNode, path: &InternedPath) -> bool {
  let norm = normalize_dir_path(path);
  dw.directories.contains_key(&norm)
    || dw
      .files
      .get(path)
      .is_some_and(|rec| matches!(rec.reported, ReportedBaseline::Directory(_)))
}

fn compute_dfs_safe_times(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
  accuracy: u64,
) -> SecondaryMap<DirId, u64> {
  fn visit(
    dir_id: DirId,
    dirs: &SlotMap<DirId, DirNode>,
    subs: &SlotMap<SubId, Subscription>,
    accuracy: u64,
    memo: &mut SecondaryMap<DirId, u64>,
    visiting: &mut FxHashSet<DirId>,
  ) -> u64 {
    if let Some(&cached) = memo.get(dir_id) {
      return cached;
    }
    if !visiting.insert(dir_id) {
      return 0;
    }
    let dw = &dirs[dir_id];
    let mut safe = dw.local_safe_time_with(accuracy);
    if dw.nested_watching {
      for child in dw.directories.values() {
        if let ChildDirState::Nested { sub, .. } = child
          && let Some(sub_rec) = subs.get(*sub)
          && sub_rec.is_active()
          && dirs.contains_key(sub_rec.dir)
        {
          safe = safe.max(visit(sub_rec.dir, dirs, subs, accuracy, memo, visiting));
        }
      }
    }
    visiting.remove(&dir_id);
    memo.insert(dir_id, safe);
    safe
  }

  let mut memo = SecondaryMap::new();
  let mut visiting = FxHashSet::default();
  for dir_id in dirs.keys() {
    visit(dir_id, dirs, subs, accuracy, &mut memo, &mut visiting);
  }
  memo
}

fn collect_directly_reachable_dirs(engine: &WatcherEngine) -> FxHashSet<DirId> {
  let mut visited = FxHashSet::default();
  let mut queue = VecDeque::new();

  for sub in engine.subs.values() {
    if !sub.is_active() {
      continue;
    }
    if matches!(
      sub.consumer,
      SubConsumer::ExternalEntry { .. } | SubConsumer::ExternalDir { .. }
    ) && engine.dirs.contains_key(sub.dir)
      && visited.insert(sub.dir)
    {
      queue.push_back(sub.dir);
    }
  }

  while let Some(dir_id) = queue.pop_front() {
    let Some(dw) = engine.dirs.get(dir_id) else {
      continue;
    };
    for child in dw.directories.values() {
      if let ChildDirState::Nested {
        sub,
        followed_real_path: None,
      } = child
        && let Some(sub_rec) = engine.subs.get(*sub)
        && sub_rec.is_active()
        && engine.dirs.contains_key(sub_rec.dir)
        && visited.insert(sub_rec.dir)
      {
        queue.push_back(sub_rec.dir);
      }
    }
  }

  visited
}

pub(crate) fn collect_time_info_draft(engine: &WatcherEngine) -> TimeInfoDraft {
  let accuracy = fs_accuracy();
  let directly_reachable = engine
    .follow_symlinks
    .then(|| collect_directly_reachable_dirs(engine));
  let safe_times = if engine.dir_symlink_edge_count > 0 {
    compute_scc_safe_times(&engine.dirs, &engine.subs, accuracy)
  } else {
    compute_dfs_safe_times(&engine.dirs, &engine.subs, accuracy)
  };

  let mut file_timestamps = TimeInfoEntries::with_capacity(engine.dirs.len() * 4);
  let mut dir_summaries = Vec::new();
  let mut dir_paths = Vec::new();
  let mut untracked_files = Vec::new();
  let mut absent_dirs = Vec::new();
  let mut non_nested_subdirs = Vec::new();
  let mut missing_dir_entries = Vec::new();
  let mut summary_idx_by_dir: SecondaryMap<DirId, usize> = SecondaryMap::new();

  for (dir_id, dw) in &engine.dirs {
    if is_internal_only_dir(dw, &engine.subs) {
      for (entry_path, sub_ids) in &dw.entry_subs {
        let is_non_followed_symlink_child = sub_ids.iter().any(|&id| {
          engine.subs.get(id).is_some_and(|s| {
            s.is_active()
              && matches!(s.consumer, SubConsumer::ParentGuard { child_dir } if !engine.follow_symlinks && engine.dirs.get(child_dir).is_some_and(|c| c.is_symlink_dir))
          })
        });
        if is_non_followed_symlink_child
          && let Some(rec) = dw.files.get(entry_path)
          && let Some(ft) = rec.time
        {
          file_timestamps.push((
            entry_path.as_str().to_owned(),
            ft.to_time_info_entry_with(accuracy),
          ));
        }
      }
      continue;
    }

    let direct = directly_reachable
      .as_ref()
      .is_none_or(|set| set.contains(&dir_id));
    let mut exported = InternedPathSet::default();
    if direct {
      for (path, rec) in &dw.files {
        if let Some(ft) = rec.time {
          file_timestamps.push((
            path.as_str().to_owned(),
            ft.to_time_info_entry_with(accuracy),
          ));
          exported.insert(path.clone());
        }
      }
    }

    let my_idx = if dw.nested_watching {
      let idx = dir_summaries.len();
      summary_idx_by_dir.insert(dir_id, idx);
      let logical_dirs: Vec<LogicalPath> = if direct {
        let mut logical_dirs: Vec<LogicalPath> = dw
          .self_subs
          .iter()
          .filter_map(|&id| engine.subs.get(id))
          .filter(|s| s.is_active())
          .filter_map(|s| match &s.consumer {
            SubConsumer::ExternalDir { logical, .. } => Some(logical.clone()),
            SubConsumer::ExternalEntry { .. }
            | SubConsumer::NestedChild { .. }
            | SubConsumer::ParentGuard { .. }
            | SubConsumer::SymlinkFileTarget { .. } => None,
          })
          .collect();
        if engine.follow_symlinks {
          logical_dirs.retain(|l| l.normalized_dir() == dw.path);
        }
        let has_nested_parent = dw.self_subs.iter().any(|&id| {
          engine
            .subs
            .get(id)
            .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::NestedChild { .. }))
        });
        if (has_nested_parent || logical_dirs.is_empty())
          && !logical_dirs.iter().any(|l| l.as_interned() == &dw.path)
        {
          logical_dirs.push(LogicalPath::new(dw.path.clone()));
        }
        logical_dirs
      } else {
        Vec::new()
      };
      let safe_time = safe_times
        .get(dir_id)
        .copied()
        .unwrap_or_else(|| dw.local_safe_time_with(accuracy));
      dir_summaries.push(DirTimeSummary {
        logical_dirs,
        exists: dw.exists,
        safe_time,
      });
      dir_paths.push(dw.path.clone());
      if !dw.exists {
        absent_dirs.push((idx, dw.path.clone()));
      }
      idx
    } else {
      non_nested_subdirs.extend(dw.directories.keys().cloned());
      usize::MAX
    };

    for (entry_path, sub_ids) in &dw.entry_subs {
      if exported.contains(entry_path) {
        continue;
      }
      let mut has_file = false;
      let mut has_missing = false;
      for &id in sub_ids {
        let Some(sub) = engine.subs.get(id) else {
          continue;
        };
        if !sub.is_active() {
          continue;
        }
        match sub.consumer {
          SubConsumer::ExternalEntry {
            kind: ExternalEntryKind::Missing,
            ..
          } => has_missing = true,
          SubConsumer::ExternalEntry { .. } => {
            has_file = true;
          }
          SubConsumer::ParentGuard { .. }
          | SubConsumer::SymlinkFileTarget { .. }
          | SubConsumer::ExternalDir { .. }
          | SubConsumer::NestedChild { .. } => {}
        }
      }
      if !has_file && !has_missing {
        continue;
      }
      if is_known_subdir_entry(dw, entry_path) {
        missing_dir_entries.push(entry_path.clone());
      } else if has_missing && !has_file {
        file_timestamps.push((entry_path.as_str().to_owned(), TimeInfoEntry::Null));
      } else {
        untracked_files.push((my_idx, entry_path.clone()));
      }
    }
  }

  if engine.follow_symlinks {
    let mut visited_stack = FxHashSet::default();
    let mut alias_edges = Vec::new();
    for (dir_id, dw) in &engine.dirs {
      let direct = directly_reachable
        .as_ref()
        .is_none_or(|set| set.contains(&dir_id));
      if !dw.nested_watching || !direct {
        continue;
      }
      for (entry_path, state) in &dw.directories {
        if let ChildDirState::Nested {
          sub,
          followed_real_path: Some(_),
        } = state
          && let Some(sub_rec) = engine.subs.get(*sub)
          && sub_rec.is_active()
          && engine.dirs.contains_key(sub_rec.dir)
        {
          alias_edges.push((dir_id, entry_path.clone(), sub_rec.dir));
        }
      }
    }

    #[allow(clippy::too_many_arguments)]
    fn project_symlink_tree(
      target_id: DirId,
      prefix: &InternedPath,
      engine: &WatcherEngine,
      accuracy: u64,
      summary_idx_by_dir: &SecondaryMap<DirId, usize>,
      dir_summaries: &mut [DirTimeSummary],
      file_timestamps: &mut TimeInfoEntries,
      visited: &mut FxHashSet<DirId>,
    ) {
      if !visited.insert(target_id) {
        return;
      }
      let Some(dw) = engine.dirs.get(target_id) else {
        visited.remove(&target_id);
        return;
      };
      if let Some(&sum_idx) = summary_idx_by_dir.get(target_id) {
        let lp = LogicalPath::new(prefix.clone());
        if !dir_summaries[sum_idx].logical_dirs.contains(&lp) {
          dir_summaries[sum_idx].logical_dirs.push(lp);
        }
      }
      for (file_path, rec) in &dw.files {
        if let Some(ft) = rec.time
          && let Ok(rel) = file_path.as_path().strip_prefix(dw.path.as_path())
          && !rel.as_str().is_empty()
        {
          let projected = prefix.join(rel);
          file_timestamps.push((
            projected.as_str().to_owned(),
            ft.to_time_info_entry_with(accuracy),
          ));
        }
      }
      for (entry_path, state) in &dw.directories {
        if let ChildDirState::Nested { sub, .. } = state
          && let Some(sub_rec) = engine.subs.get(*sub)
          && sub_rec.is_active()
          && let Some(name) = entry_path.file_name()
        {
          let next_prefix = InternedPath::from(prefix.join(name));
          project_symlink_tree(
            sub_rec.dir,
            &next_prefix,
            engine,
            accuracy,
            summary_idx_by_dir,
            dir_summaries,
            file_timestamps,
            visited,
          );
        }
      }
      visited.remove(&target_id);
    }

    for (parent_id, entry_path, target_id) in alias_edges {
      visited_stack.clear();
      visited_stack.insert(parent_id);
      project_symlink_tree(
        target_id,
        &entry_path,
        engine,
        accuracy,
        &summary_idx_by_dir,
        &mut dir_summaries,
        &mut file_timestamps,
        &mut visited_stack,
      );
    }
  }

  TimeInfoDraft {
    file_timestamps,
    dir_summaries,
    dir_paths,
    untracked_files,
    absent_dirs,
    non_nested_subdirs,
    missing_dir_entries,
    follow_symlinks: engine.follow_symlinks,
  }
}

impl TimeInfoDraft {
  /// Completes rare fallback probes off the Actor thread and produces final
  /// `(file_timestamps, directory_timestamps)` tables.
  pub(crate) fn finalize(mut self) -> (TimeInfoEntries, TimeInfoEntries) {
    let mut disk_states: Vec<DirDiskState> = self
      .dir_summaries
      .iter()
      .map(|s| {
        if s.exists {
          DirDiskState::Directory
        } else {
          DirDiskState::Absent
        }
      })
      .collect();

    let mut summary_by_path: FxHashMap<InternedPath, usize> =
      FxHashMap::with_capacity_and_hasher(self.dir_paths.len(), Default::default());
    for (idx, p) in self.dir_paths.iter().enumerate() {
      summary_by_path.insert(p.clone(), idx);
    }

    let mut bumped: Vec<(usize, u64)> = Vec::new();
    for (summary_idx, path) in std::mem::take(&mut self.untracked_files) {
      let info = disk_mtime(&path)
        .map(FileTime::initial)
        .map_or(TimeInfoEntry::Null, |ft| {
          if ft.safe_time > 0 && summary_idx != usize::MAX {
            bumped.push((summary_idx, ft.safe_time));
          }
          ft.to_time_info_entry()
        });
      self.file_timestamps.push((path.as_str().to_owned(), info));
    }

    let mut has_non_dir_entry = false;
    for (idx, norm) in std::mem::take(&mut self.absent_dirs) {
      match probe_absent_dir(&norm) {
        AbsentDirProbe::Directory { mtime } => {
          disk_states[idx] = DirDiskState::Directory;
          let st = mtime_safe_time(mtime);
          self.dir_summaries[idx].safe_time = self.dir_summaries[idx].safe_time.max(st);
          if self.dir_summaries[idx].safe_time > 0 {
            bumped.push((idx, self.dir_summaries[idx].safe_time));
          }
        }
        AbsentDirProbe::NonDirectoryEntry => {
          disk_states[idx] = DirDiskState::NonDirectoryEntry;
          has_non_dir_entry = true;
        }
        AbsentDirProbe::Absent => {}
      }
    }

    for (idx, st) in bumped {
      if let Some(path) = self.dir_paths.get(idx) {
        for ancestor in path.ancestors() {
          let norm = normalize_dir_path(&InternedPath::from(ancestor));
          if let Some(&ancestor_idx) = summary_by_path.get(&norm)
            && disk_states[ancestor_idx] == DirDiskState::Directory
          {
            self.dir_summaries[ancestor_idx].safe_time =
              self.dir_summaries[ancestor_idx].safe_time.max(st);
          }
        }
      }
    }

    let mut seen_existence_dirs = InternedPathSet::default();
    for path in std::mem::take(&mut self.missing_dir_entries) {
      let norm = normalize_dir_path(&path);
      let suppress = summary_by_path.get(&norm).is_some_and(|&idx| {
        (self.follow_symlinks
          || self.dir_summaries[idx]
            .logical_dirs
            .iter()
            .any(|l| l.as_interned() == &path))
          && disk_states[idx] != DirDiskState::NonDirectoryEntry
      });
      if !suppress && seen_existence_dirs.insert(path.clone()) {
        self.file_timestamps.push((
          path.as_str().to_owned(),
          TimeInfoEntry::ExistenceOnlyTimeEntry,
        ));
      }
    }

    for subdir in std::mem::take(&mut self.non_nested_subdirs) {
      if !summary_by_path.contains_key(&subdir) && seen_existence_dirs.insert(subdir.clone()) {
        self.file_timestamps.push((
          subdir.as_str().to_owned(),
          TimeInfoEntry::ExistenceOnlyTimeEntry,
        ));
      }
    }

    let present_file_names: FxHashSet<String> = if has_non_dir_entry {
      self
        .file_timestamps
        .iter()
        .filter(|(_, entry)| !matches!(entry, TimeInfoEntry::Null))
        .map(|(name, _)| name.clone())
        .collect()
    } else {
      FxHashSet::default()
    };

    let mut directory_timestamps = TimeInfoEntries::with_capacity(self.dir_summaries.len());
    for (summary, state) in self.dir_summaries.into_iter().zip(disk_states) {
      for logical in summary.logical_dirs {
        let name = logical.as_str().to_owned();
        match state {
          DirDiskState::Directory => {
            self
              .file_timestamps
              .push((name.clone(), TimeInfoEntry::ExistenceOnlyTimeEntry));
            directory_timestamps.push((
              name,
              TimeInfoEntry::OnlySafeTimeEntry {
                safe_time: summary.safe_time,
              },
            ));
          }
          DirDiskState::NonDirectoryEntry => {
            if !present_file_names.contains(&name) {
              self
                .file_timestamps
                .push((name.clone(), TimeInfoEntry::Null));
            }
            directory_timestamps.push((name, TimeInfoEntry::Null));
          }
          DirDiskState::Absent => {
            self
              .file_timestamps
              .push((name.clone(), TimeInfoEntry::Null));
            directory_timestamps.push((name, TimeInfoEntry::Null));
          }
        }
      }
    }
    (self.file_timestamps, directory_timestamps)
  }
}

fn probe_absent_dir(norm: &InternedPath) -> AbsentDirProbe {
  let os_path = os_dir_path(norm);
  match std::fs::metadata(&*os_path) {
    Ok(meta) if meta.is_dir() => metadata_mtime(&meta).map_or(AbsentDirProbe::Absent, |mtime| {
      AbsentDirProbe::Directory { mtime }
    }),
    Ok(_) => AbsentDirProbe::NonDirectoryEntry,
    Err(_) if std::fs::symlink_metadata(&*os_path).is_ok() => AbsentDirProbe::NonDirectoryEntry,
    Err(_) => AbsentDirProbe::Absent,
  }
}
