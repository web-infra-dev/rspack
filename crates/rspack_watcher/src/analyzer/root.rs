use std::sync::Mutex;

use rspack_paths::{InternedPath, InternedPathDashSet, InternedPathMap, InternedPathSet};

use super::{Analyzer, WatchPattern};
use crate::{
  reduce_plan::reduce_plan_with_symlink_check,
  subscriptions::SubscriptionView,
  watcher_manager::{normalize_dir_path, os_dir_path},
};

const DEFAULT_WATCHER_LIMIT: usize = 20;
const MAX_INVALIDATED_PATHS: usize = 1024;

/// Multi-root recursive watch planner for platforms with native recursive
/// watching (macOS FSEvents and Windows `ReadDirectoryChangesW`).
///
/// Resolves subscribed targets to their nearest existing physical directories,
/// collapses redundant subdirectories without crossing symlinked directories,
/// and applies `reduce_plan` when Watch Roots exceed `watcher_limit`.
pub struct WatcherRootAnalyzer {
  watcher_limit: usize,
  state: Mutex<RootAnalyzerState>,
  invalidated: Mutex<InvalidatedPaths>,
}

impl Default for WatcherRootAnalyzer {
  fn default() -> Self {
    Self::with_limit(DEFAULT_WATCHER_LIMIT)
  }
}

impl WatcherRootAnalyzer {
  pub(crate) fn with_limit(watcher_limit: usize) -> Self {
    Self {
      watcher_limit,
      state: Mutex::new(RootAnalyzerState::default()),
      invalidated: Mutex::new(InvalidatedPaths::default()),
    }
  }
}

#[derive(Default)]
struct InvalidatedPaths {
  paths: InternedPathSet,
  all: bool,
}

#[derive(Default)]
struct RootPathBucket {
  entries: InternedPathMap<Option<InternedPath>>,
  symlink_dependent: InternedPathSet,
}

#[derive(Default)]
struct RootAnalyzerState {
  files: RootPathBucket,
  dirs: RootPathBucket,
  dir_counts: InternedPathMap<usize>,
  watch_roots: InternedPathSet,
  merged_roots: InternedPathSet,
  cached_patterns: Vec<WatchPattern>,
  plan_dirty: bool,
}

impl RootPathBucket {
  fn collect_dirty(
    &self,
    sets: &[(
      &InternedPathDashSet,
      &InternedPathDashSet,
      &InternedPathDashSet,
    )],
    invalidated: &InvalidatedPaths,
    is_registered: impl Fn(&InternedPath) -> bool,
  ) -> InternedPathSet {
    let mut dirty = self.symlink_dependent.clone();
    for &(_, added, removed) in sets {
      dirty.extend(added.iter().map(|path| path.clone()));
      for path in removed.iter() {
        if !is_registered(&path) && self.entries.contains_key(&*path) {
          dirty.insert(path.clone());
        }
      }
    }
    if invalidated.all || !invalidated.paths.is_empty() {
      for &(all, _, _) in sets {
        for path in all.iter() {
          let path = path.clone();
          if invalidated.all
            || path
              .ancestors()
              .any(|ancestor| invalidated.paths.contains(&InternedPath::from(ancestor)))
          {
            dirty.insert(path);
          }
        }
      }
    }
    dirty
  }

  /// Replaces the resolved directory for `path`. Returns `true` when the set of
  /// active directories in `dir_counts` changed (0 -> 1 or 1 -> 0).
  fn replace(
    &mut self,
    dir_counts: &mut InternedPathMap<usize>,
    path: InternedPath,
    next: Option<(Option<InternedPath>, bool)>,
  ) -> bool {
    let mut membership_changed = false;
    self.symlink_dependent.remove(&path);
    if let Some(Some(prev_dir)) = self.entries.remove(&path) {
      let count = dir_counts
        .get_mut(&prev_dir)
        .expect("root watch directory count");
      *count -= 1;
      if *count == 0 {
        dir_counts.remove(&prev_dir);
        membership_changed = true;
      }
    }
    if let Some((next_dir, recheck)) = next {
      if recheck {
        self.symlink_dependent.insert(path.clone());
      }
      if let Some(dir) = &next_dir {
        let entry = dir_counts.entry(dir.clone()).or_default();
        if *entry == 0 {
          membership_changed = true;
        }
        *entry += 1;
      }
      self.entries.insert(path, next_dir);
    }
    membership_changed
  }
}

impl Analyzer for WatcherRootAnalyzer {
  fn analyze<'a>(&self, path_accessor: SubscriptionView<'a>) -> Vec<WatchPattern> {
    let mut state_guard = self.state.lock().expect("root analyzer lock poisoned");
    let state = &mut *state_guard;
    let invalidated = std::mem::take(
      &mut *self
        .invalidated
        .lock()
        .expect("root invalidation lock poisoned"),
    );

    let follow_symlinks = path_accessor.follow_symlinks();
    let (all_files, _, _) = path_accessor.files();
    let (all_dirs, _, _) = path_accessor.directories();
    let (all_missing, _, _) = path_accessor.missing();
    let is_file_registered =
      |path: &InternedPath| all_files.contains(path) || all_missing.contains(path);

    let dirty_files = state.files.collect_dirty(
      &[path_accessor.files(), path_accessor.missing()],
      &invalidated,
      is_file_registered,
    );
    let dirty_dirs =
      state
        .dirs
        .collect_dirty(&[path_accessor.directories()], &invalidated, |path| {
          all_dirs.contains(path)
        });

    let mut resolutions = InternedPathMap::default();
    let mut symlink_ancestors = InternedPathMap::default();
    let mut plan_changed = invalidated.all || !invalidated.paths.is_empty();

    for path in dirty_files {
      let next = is_file_registered(&path).then(|| {
        if follow_symlinks {
          find_parent_existing_directory(&path, &mut resolutions, &mut symlink_ancestors)
            .map_or((None, false), |(dir, recheck)| (Some(dir), recheck))
        } else {
          find_existing_directory(path.clone(), &mut resolutions, &mut symlink_ancestors).map_or(
            (None, false),
            |(dir, recheck, non_directory_symlink)| {
              let recheck = recheck || (non_directory_symlink && all_missing.contains(&path));
              (Some(dir), recheck)
            },
          )
        }
      });
      if state.files.replace(&mut state.dir_counts, path, next) {
        plan_changed = true;
      }
    }

    for path in dirty_dirs {
      let next = all_dirs.contains(&path).then(|| {
        find_existing_directory(path.clone(), &mut resolutions, &mut symlink_ancestors)
          .map_or((None, false), |(dir, recheck, non_directory_symlink)| {
            (Some(dir), recheck || non_directory_symlink)
          })
      });
      if state.dirs.replace(&mut state.dir_counts, path, next) {
        plan_changed = true;
      }
    }

    if plan_changed || state.plan_dirty {
      let active_dirs: InternedPathSet = state.dir_counts.keys().cloned().collect();
      let (watch_roots, next_roots, next_merged_roots) = recompute_watch_roots(
        &active_dirs,
        &state.watch_roots,
        &state.merged_roots,
        self.watcher_limit,
      );
      state.watch_roots = next_roots;
      state.merged_roots = next_merged_roots;
      state.cached_patterns = watch_roots
        .into_iter()
        .map(|path| WatchPattern {
          path,
          mode: notify::RecursiveMode::Recursive,
        })
        .collect();
      state.plan_dirty = false;
    }

    state.cached_patterns.clone()
  }

  fn invalidate_path(&self, path: &InternedPath) {
    let mut invalidated = self
      .invalidated
      .lock()
      .expect("root invalidation lock poisoned");
    if invalidated.all {
      return;
    }
    invalidated.paths.insert(path.clone());
    if invalidated.paths.len() >= MAX_INVALIDATED_PATHS {
      *invalidated = InvalidatedPaths {
        all: true,
        ..Default::default()
      };
    }
  }

  fn invalidate_all(&self) {
    *self
      .invalidated
      .lock()
      .expect("root invalidation lock poisoned") = InvalidatedPaths {
      all: true,
      ..Default::default()
    };
  }
}

/// Computes a deterministic, hysteresis-stabilized set of Watch Roots.
///
/// Existing Watch Roots stay pinned while they remain valid directories that
/// still cover active directories (either because they are active themselves,
/// were produced by a previous `reduce_plan` merge, or cover multiple active
/// subdirectories). Only when adding uncovered directories exceeds
/// `watcher_limit` does `reduce_plan` run, targeting a 10% buffer below the
/// limit so subsequent additions hit the fast path without reshuffling.
fn recompute_watch_roots(
  active_dirs: &InternedPathSet,
  prev_roots: &InternedPathSet,
  prev_merged_roots: &InternedPathSet,
  watcher_limit: usize,
) -> (Vec<InternedPath>, InternedPathSet, InternedPathSet) {
  if active_dirs.is_empty() {
    return (
      Vec::new(),
      InternedPathSet::default(),
      InternedPathSet::default(),
    );
  }

  let mut symlink_cache = InternedPathMap::default();
  let mut valid_non_symlink_dirs = InternedPathMap::default();
  let mut coverage_counts: InternedPathMap<usize> = InternedPathMap::default();

  for dir in active_dirs {
    if let Some(owner) = find_covering_prev_root(
      dir,
      prev_roots,
      &mut symlink_cache,
      &mut valid_non_symlink_dirs,
    ) {
      *coverage_counts.entry(owner).or_default() += 1;
    }
  }

  let mut retained_roots = InternedPathSet::default();
  for (root, count) in coverage_counts {
    if active_dirs.contains(&root) || prev_merged_roots.contains(&root) || count >= 2 {
      retained_roots.insert(root);
    }
  }

  let mut candidate_set = retained_roots.clone();
  for dir in active_dirs {
    if !is_covered_by_set(dir, &retained_roots, &mut symlink_cache) {
      candidate_set.insert(dir.clone());
    }
  }

  let mut candidates = collapse_covered_dirs(&candidate_set, &mut symlink_cache);
  candidates.sort_unstable_by(|a, b| a.as_path().cmp(b.as_path()));

  let mut watch_roots = if candidates.len() > watcher_limit {
    let target_limit = hysteresis_target_limit(watcher_limit);
    reduce_plan_with_symlink_check(candidates, target_limit, |target| {
      is_symlink_cached(target, &mut symlink_cache)
    })
  } else {
    candidates
  };
  watch_roots.sort_unstable_by(|a, b| a.as_path().cmp(b.as_path()));

  let next_roots: InternedPathSet = watch_roots.iter().cloned().collect();
  let next_merged_roots: InternedPathSet = watch_roots
    .iter()
    .filter(|root| prev_merged_roots.contains(*root) || !active_dirs.contains(*root))
    .cloned()
    .collect();

  (watch_roots, next_roots, next_merged_roots)
}

fn hysteresis_target_limit(watcher_limit: usize) -> usize {
  if watcher_limit == 0 {
    0
  } else {
    (watcher_limit * 9 / 10).max(1)
  }
}

fn find_covering_prev_root(
  dir: &InternedPath,
  prev_roots: &InternedPathSet,
  symlink_cache: &mut InternedPathMap<bool>,
  valid_non_symlink_dirs: &mut InternedPathMap<bool>,
) -> Option<InternedPath> {
  if prev_roots.contains(dir) {
    return Some(dir.clone());
  }
  let mut current = dir.clone();
  loop {
    if is_symlink_cached(&current, symlink_cache) {
      return None;
    }
    let parent = current
      .parent()
      .map(|p| normalize_dir_path(&InternedPath::from(p)))?;
    if parent == current {
      return None;
    }
    if prev_roots.contains(&parent)
      && is_valid_non_symlink_dir(&parent, symlink_cache, valid_non_symlink_dirs)
    {
      return Some(parent);
    }
    current = parent;
  }
}

fn is_covered_by_set(
  dir: &InternedPath,
  roots: &InternedPathSet,
  symlink_cache: &mut InternedPathMap<bool>,
) -> bool {
  if roots.contains(dir) {
    return true;
  }
  let mut current = dir.clone();
  loop {
    if is_symlink_cached(&current, symlink_cache) {
      return false;
    }
    let Some(parent) = current
      .parent()
      .map(|p| normalize_dir_path(&InternedPath::from(p)))
    else {
      return false;
    };
    if parent == current {
      return false;
    }
    if roots.contains(&parent) {
      return true;
    }
    current = parent;
  }
}

fn is_valid_non_symlink_dir(
  path: &InternedPath,
  symlink_cache: &mut InternedPathMap<bool>,
  cache: &mut InternedPathMap<bool>,
) -> bool {
  if let Some(&cached) = cache.get(path) {
    return cached;
  }
  let valid = match os_dir_path(path).symlink_metadata() {
    Ok(meta) => {
      let is_link = meta.file_type().is_symlink();
      symlink_cache.insert(path.clone(), is_link);
      !is_link && meta.file_type().is_dir()
    }
    Err(_) => {
      symlink_cache.insert(path.clone(), false);
      false
    }
  };
  cache.insert(path.clone(), valid);
  valid
}

/// Drops any directory that is already covered by a recursive Watch Root at an
/// ancestor, stopping at symlinked directories because native recursive
/// watchers do not traverse symlinks.
fn collapse_covered_dirs(
  active_dirs: &InternedPathSet,
  symlink_cache: &mut InternedPathMap<bool>,
) -> Vec<InternedPath> {
  let mut roots = Vec::with_capacity(active_dirs.len());
  for dir in active_dirs {
    let mut covered = false;
    let mut current = dir.clone();
    loop {
      if is_symlink_cached(&current, symlink_cache) {
        break;
      }
      let Some(parent) = current
        .parent()
        .map(|p| normalize_dir_path(&InternedPath::from(p)))
      else {
        break;
      };
      if parent == current {
        break;
      }
      if active_dirs.contains(&parent) {
        covered = true;
        break;
      }
      current = parent;
    }
    if !covered {
      roots.push(dir.clone());
    }
  }
  roots
}

fn is_symlink_cached(path: &InternedPath, cache: &mut InternedPathMap<bool>) -> bool {
  if let Some(&cached) = cache.get(path) {
    return cached;
  }
  let is_link = os_dir_path(path).is_symlink();
  cache.insert(path.clone(), is_link);
  is_link
}

fn find_parent_existing_directory(
  path: &InternedPath,
  resolutions: &mut InternedPathMap<Option<(InternedPath, bool, bool)>>,
  symlink_ancestors: &mut InternedPathMap<bool>,
) -> Option<(InternedPath, bool)> {
  let parent = path.parent()?;
  find_existing_directory(
    normalize_dir_path(&InternedPath::from(parent)),
    resolutions,
    symlink_ancestors,
  )
  .map(|(dir, recheck, _)| (dir, recheck))
}

fn find_existing_directory(
  path: InternedPath,
  resolutions: &mut InternedPathMap<Option<(InternedPath, bool, bool)>>,
  symlink_ancestors: &mut InternedPathMap<bool>,
) -> Option<(InternedPath, bool, bool)> {
  let norm = normalize_dir_path(&path);
  if let Some(resolution) = resolutions.get(&norm) {
    return resolution.clone();
  }
  let os_path = os_dir_path(&norm);
  let metadata = os_path.metadata();
  let resolution = if metadata.as_ref().is_ok_and(|metadata| metadata.is_dir()) {
    Some((
      norm.clone(),
      has_symlink_ancestor(&norm, symlink_ancestors),
      false,
    ))
  } else {
    let non_directory_symlink = os_path.is_symlink();
    let unresolved_symlink = metadata.is_err() && non_directory_symlink;
    norm
      .parent()
      .and_then(|parent| {
        let parent_path = normalize_dir_path(&InternedPath::from(parent));
        if parent_path == norm {
          return None;
        }
        find_existing_directory(parent_path, resolutions, symlink_ancestors)
      })
      .map(|(directory, recheck, parent_symlink)| {
        (
          directory,
          recheck || unresolved_symlink || parent_symlink,
          non_directory_symlink,
        )
      })
  };
  resolutions.insert(norm, resolution.clone());
  resolution
}

fn has_symlink_ancestor(
  path: &InternedPath,
  symlink_ancestors: &mut InternedPathMap<bool>,
) -> bool {
  if let Some(has_symlink) = symlink_ancestors.get(path) {
    return *has_symlink;
  }
  let has_symlink = os_dir_path(path).is_symlink()
    || path.parent().is_some_and(|parent| {
      let parent_path = normalize_dir_path(&InternedPath::from(parent));
      parent_path != *path && has_symlink_ancestor(&parent_path, symlink_ancestors)
    });
  symlink_ancestors.insert(path.clone(), has_symlink);
  has_symlink
}

#[cfg(test)]
mod tests {
  use std::time::SystemTime;

  use rspack_paths::{AssertUtf8, InternedPath};

  use super::*;
  use crate::subscriptions::SubscriptionState;

  #[tokio::test]
  async fn test_find_watch_root() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();
    let file_0 = InternedPath::from(current_dir.join("Cargo.toml"));
    let file_1 = InternedPath::from(current_dir.join("src/lib.rs"));
    let dir_0 = InternedPath::from(current_dir.clone());
    let dir_1 = InternedPath::from(current_dir.join("src"));
    let state = SubscriptionState::default();
    let files = (vec![file_0, file_1], vec![]);
    let dirs = (vec![dir_0, dir_1], vec![]);
    let missing = (vec![], vec![]);
    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();

    let analyzer = WatcherRootAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 1);
    assert_eq!(watch_patterns[0].path, InternedPath::from(current_dir));
    assert_eq!(watch_patterns[0].mode, notify::RecursiveMode::Recursive);
  }

  #[tokio::test]
  async fn test_find_with_missing() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();

    let state = SubscriptionState::default();
    let files = (vec![], vec![]);
    let dirs = (vec![], vec![]);
    let missing = (
      vec![
        current_dir.join("_missing").join("a").into(),
        current_dir.join("_missing").join("b").into(),
        current_dir.join("_missing").join("c.js").into(),
      ],
      vec![],
    );

    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();

    let analyzer = WatcherRootAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 1);
    assert_eq!(watch_patterns[0].path, InternedPath::from(current_dir));
  }

  #[tokio::test]
  async fn test_analyze_cancels_cross_set_migration() {
    let base = std::env::current_dir().expect("cwd").assert_utf8();
    let sm = InternedPath::from(base.join("__mig__").join("some-module"));
    let sub = |s: &str| InternedPath::from(base.join("__mig__").join("some-module").join(s));

    let state = SubscriptionState::default();
    let analyzer = WatcherRootAnalyzer::default();

    state
      .update_with_start_time(
        (vec![], vec![]),
        (vec![], vec![]),
        (vec![sm.clone()], vec![]),
        SystemTime::now(),
      )
      .await
      .unwrap();
    analyzer.analyze(state.view());
    state.reset();

    state
      .update_with_start_time(
        (vec![sub("index.js")], vec![]),
        (vec![sm.clone()], vec![]),
        (vec![sub("package.json"), sub("index")], vec![sm.clone()]),
        SystemTime::now(),
      )
      .await
      .unwrap();

    let patterns = analyzer.analyze(state.view());
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].path, InternedPath::from(base));
    assert_eq!(patterns[0].mode, notify::RecursiveMode::Recursive);
  }
}
