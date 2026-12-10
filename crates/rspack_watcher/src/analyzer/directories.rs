use std::sync::Mutex;

use rspack_paths::{InternedPath, InternedPathDashSet, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use super::{Analyzer, WatchPattern};
use crate::{subscriptions::SubscriptionView, watcher_manager::os_dir_path};

/// `WatcherDirectoriesAnalyzer` analyzes the path register and determines
///
/// which directories should be watched individually (non-recursively).
/// This is typically used on platforms where recursive watching is not
/// available or not desired, so each directory is watched separately.
#[derive(Default)]
pub struct WatcherDirectoriesAnalyzer {
  state: Mutex<DirectoryAnalyzerState>,
  invalidated: Mutex<InvalidatedPaths>,
}

#[derive(Default)]
struct InvalidatedPaths {
  paths: InternedPathSet,
  all: bool,
}

#[derive(Default)]
struct PathWatchBucket {
  entries: InternedPathMap<Option<WatchPattern>>,
  symlink_dependent: InternedPathSet,
}

#[derive(Default)]
struct DirectoryAnalyzerState {
  files: PathWatchBucket,
  dirs: PathWatchBucket,
  patterns: FxHashMap<WatchPattern, usize>,
}

impl PathWatchBucket {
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

  fn replace(
    &mut self,
    patterns: &mut FxHashMap<WatchPattern, usize>,
    path: InternedPath,
    next: Option<(Option<WatchPattern>, bool)>,
  ) {
    self.symlink_dependent.remove(&path);
    if let Some(Some(pattern)) = self.entries.remove(&path) {
      let count = patterns.get_mut(&pattern).expect("watch requirement");
      *count -= 1;
      if *count == 0 {
        patterns.remove(&pattern);
      }
    }
    if let Some((pattern, recheck)) = next {
      if recheck {
        self.symlink_dependent.insert(path.clone());
      }
      if let Some(pattern) = &pattern {
        *patterns.entry(pattern.clone()).or_default() += 1;
      }
      self.entries.insert(path, pattern);
    }
  }
}

impl Analyzer for WatcherDirectoriesAnalyzer {
  fn analyze<'a>(&self, path_accessor: SubscriptionView<'a>) -> Vec<WatchPattern> {
    let mut state_guard = self.state.lock().expect("directory analyzer lock poisoned");
    let state = &mut *state_guard;
    let invalidated = std::mem::take(
      &mut *self
        .invalidated
        .lock()
        .expect("directory invalidation lock poisoned"),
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

    for path in dirty_files {
      let next = is_file_registered(&path).then(|| {
        if follow_symlinks {
          find_parent_watch_pattern(&path, &mut resolutions, &mut symlink_ancestors)
            .map_or((None, false), |(pattern, recheck)| (Some(pattern), recheck))
        } else {
          find_existing_directory(path.clone(), &mut resolutions, &mut symlink_ancestors).map_or(
            (None, false),
            |(dir, depth, recheck, non_directory_symlink)| {
              let recheck = recheck || (non_directory_symlink && all_missing.contains(&path));
              (Some(watch_pattern(dir, depth)), recheck)
            },
          )
        }
      });
      state.files.replace(&mut state.patterns, path, next);
    }

    for path in dirty_dirs {
      let next = all_dirs.contains(&path).then(|| {
        find_existing_directory(path.clone(), &mut resolutions, &mut symlink_ancestors).map_or(
          (None, false),
          |(dir, depth, recheck, non_directory_symlink)| {
            (
              Some(watch_pattern(dir, depth)),
              recheck || non_directory_symlink,
            )
          },
        )
      });
      state.dirs.replace(&mut state.patterns, path, next);
    }

    state.patterns.keys().cloned().collect()
  }

  fn invalidate_path(&self, path: &InternedPath) {
    let mut invalidated = self
      .invalidated
      .lock()
      .expect("directory invalidation lock poisoned");
    if invalidated.all {
      return;
    }
    invalidated.paths.insert(path.clone());
    // Filtered events may never trigger another analyze, so bound retained path names.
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
      .expect("directory invalidation lock poisoned") = InvalidatedPaths {
      all: true,
      ..Default::default()
    };
  }
}

fn watch_pattern(dir: InternedPath, depth: u32) -> WatchPattern {
  WatchPattern {
    path: dir,
    mode: if depth >= DIRECTORY_WATCH_DEPTH {
      notify::RecursiveMode::Recursive
    } else {
      notify::RecursiveMode::NonRecursive
    },
  }
}

fn find_parent_watch_pattern(
  path: &InternedPath,
  resolutions: &mut InternedPathMap<Option<(InternedPath, u32, bool, bool)>>,
  symlink_ancestors: &mut InternedPathMap<bool>,
) -> Option<(WatchPattern, bool)> {
  let parent = path.parent()?;
  find_existing_directory(InternedPath::from(parent), resolutions, symlink_ancestors)
    .map(|(dir, depth, recheck, _)| (watch_pattern(dir, depth + 1), recheck))
}

const DIRECTORY_WATCH_DEPTH: u32 = 2;
const MAX_INVALIDATED_PATHS: usize = 1024;

fn find_existing_directory(
  path: InternedPath,
  resolutions: &mut InternedPathMap<Option<(InternedPath, u32, bool, bool)>>,
  symlink_ancestors: &mut InternedPathMap<bool>,
) -> Option<(InternedPath, u32, bool, bool)> {
  if let Some(resolution) = resolutions.get(&path) {
    return resolution.clone();
  }
  let os_path = os_dir_path(&path);
  let metadata = os_path.metadata();
  let resolution = if metadata.as_ref().is_ok_and(|metadata| metadata.is_dir()) {
    Some((
      path.clone(),
      0,
      has_symlink_ancestor(&path, symlink_ancestors),
      false,
    ))
  } else {
    // A non-directory link can become a directory outside native watch coverage.
    let non_directory_symlink = os_path.is_symlink();
    let unresolved_symlink = metadata.is_err() && non_directory_symlink;
    path
      .parent()
      .and_then(|parent| {
        find_existing_directory(InternedPath::from(parent), resolutions, symlink_ancestors)
      })
      .map(|(directory, depth, recheck, parent_symlink)| {
        (
          directory,
          depth + 1,
          recheck || unresolved_symlink || parent_symlink,
          non_directory_symlink,
        )
      })
  };
  resolutions.insert(path, resolution.clone());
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
    || path
      .parent()
      .is_some_and(|parent| has_symlink_ancestor(&InternedPath::from(parent), symlink_ancestors));
  symlink_ancestors.insert(path.clone(), has_symlink);
  has_symlink
}

#[cfg(test)]
mod tests {
  use std::time::SystemTime;

  use rspack_paths::AssertUtf8;

  use super::*;
  use crate::subscriptions::SubscriptionState;

  #[tokio::test]
  async fn test_find_watch_directories() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();
    let state = SubscriptionState::default();
    let files = (
      vec![
        current_dir.join("Cargo.toml").into(),
        current_dir.join("src/lib.rs").into(),
      ],
      vec![],
    );

    let dirs = (vec![current_dir.join("src").into()], vec![]);

    let missing = (vec![], vec![]);

    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();
    let analyzer = WatcherDirectoriesAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 2);
    assert!(watch_patterns.contains(&{
      WatchPattern {
        path: InternedPath::from(current_dir.clone()),
        mode: notify::RecursiveMode::NonRecursive,
      }
    }));
    assert!(watch_patterns.contains(&WatchPattern {
      path: InternedPath::from(current_dir.join("src")),
      mode: notify::RecursiveMode::NonRecursive
    }));
  }

  #[tokio::test]
  async fn test_find_non_exists_watcher_directories() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();
    let dir_0 = InternedPath::from(current_dir.join("src"));

    let state = SubscriptionState::default();
    let files = (
      vec![
        current_dir.join("Cargo.toml").into(),
        current_dir.join("src/a/b/c/d.rs").into(),
      ],
      vec![],
    );
    let dirs = (
      vec![
        current_dir.join("src").into(),
        current_dir.join("src/b/c/d/e").into(),
      ],
      vec![],
    );
    let missing = (vec![], vec![]);

    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();

    let analyzer = WatcherDirectoriesAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 3);
    assert!(watch_patterns.contains(&WatchPattern {
      path: dir_0.clone(),
      mode: notify::RecursiveMode::NonRecursive,
    }));
    assert!(watch_patterns.contains(&WatchPattern {
      path: dir_0,
      mode: notify::RecursiveMode::Recursive,
    }));
    assert!(watch_patterns.contains(&WatchPattern {
      path: InternedPath::from(current_dir),
      mode: notify::RecursiveMode::NonRecursive,
    }));
  }
}
