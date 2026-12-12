use rspack_paths::{InternedPath, InternedPathSet};

use super::present::PresentEntry;
use crate::{
  directory_watcher::DirectoryWatcher,
  time::metadata_mtime,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

/// Returns `true` if descending into `target_dir` from `owner_dir` would form
/// a symlink cycle with any active ancestor context (including cross-package
/// cycles reached via `canonical_alias` hops).
#[inline(never)]
pub(super) fn is_symlink_target_cycle(
  manager: &WatcherManager,
  owner_dir: &InternedPath,
  target_dir: &InternedPath,
) -> bool {
  let target_norm = normalize_dir_path(target_dir);
  let mut stack = vec![normalize_dir_path(owner_dir)];
  let mut visited = InternedPathSet::default();

  while let Some(dir) = stack.pop() {
    if !visited.insert(dir.clone()) {
      continue;
    }
    if dir.starts_with(&target_norm) {
      return true;
    }
    if let Some(dw) = manager.directories.get(&dir) {
      if let Some(alias) = dw.routes().canonical_alias()
        && alias.starts_with(&target_norm)
      {
        return true;
      }
      if dw.has_explicit_directory_sub()
        && let Ok(real) = std::fs::canonicalize(os_dir_path(&dir).as_ref())
        && let Ok(real_utf8) = rspack_paths::Utf8PathBuf::from_path_buf(real)
        && real_utf8.starts_with(target_norm.as_str())
      {
        return true;
      }
      dw.routes().for_each_forward_parent(|parent| {
        if !visited.contains(parent) {
          stack.push(parent.clone());
        }
      });
    }
    if let Some(parent) = DirectoryWatcher::owner(&dir)
      && !visited.contains(&parent)
    {
      stack.push(parent);
    }
  }

  false
}

/// Collects sibling alias paths corresponding to an event on `target_path`.
///
/// Handles both:
/// - Events arriving on a canonical symlink target (e.g. macOS/Windows FSEvents
///   delivering `/outside/sub/deep.js` -> mirrors to `ctx/linked/sub/deep.js`).
/// - Events arriving on one symlink alias (e.g. Linux inotify delivering
///   `ctx-b/dep/index.js` -> mirrors to sibling `ctx-a/dep/index.js`).
#[inline(never)]
fn collect_symlink_alias_paths(
  manager: &WatcherManager,
  target_path: &InternedPath,
) -> Vec<InternedPath> {
  let mut aliases = Vec::new();
  let mut seen_alias_dirs = InternedPathSet::default();

  for ancestor_ref in target_path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_ref));
    let (canonical_target, direct_parents) = {
      let Some(dw) = manager.directories.get(&ancestor) else {
        continue;
      };
      let alias = dw.routes().canonical_alias().cloned();
      let mut parents = Vec::new();
      if dw.routes().has_non_lexical_forward_parent(&ancestor) {
        let lexical_owner = DirectoryWatcher::owner(&ancestor);
        dw.routes().for_each_forward_parent(|parent| {
          if lexical_owner.as_ref() != Some(parent) {
            parents.push(parent.clone());
          }
        });
      }
      (alias, parents)
    };

    let Ok(rel) = target_path.strip_prefix(&ancestor) else {
      continue;
    };
    if rel.as_str().is_empty() {
      continue;
    }

    // Case A: `ancestor` is itself a canonical target directory with symlink aliases.
    for parent_dir in direct_parents {
      if parent_dir != ancestor
        && manager
          .directories
          .get(&parent_dir)
          .is_some_and(|dw| dw.routes().canonical_alias() == Some(&ancestor))
        && seen_alias_dirs.insert(parent_dir.clone())
      {
        aliases.push(InternedPath::from(parent_dir.join(rel)));
      }
    }

    // Case B: `ancestor` is a symlink alias pointing to `canonical_target`; mirror
    // to any sibling aliases sharing `canonical_target`.
    if let Some(canon) = canonical_target {
      let mut sibling_aliases = Vec::new();
      if let Some(canon_dw) = manager.directories.get(&canon) {
        canon_dw.routes().for_each_forward_parent(|parent| {
          if parent != &ancestor {
            sibling_aliases.push(parent.clone());
          }
        });
      }
      for sibling in sibling_aliases {
        if manager
          .directories
          .get(&sibling)
          .is_some_and(|dw| dw.routes().canonical_alias() == Some(&canon))
          && seen_alias_dirs.insert(sibling.clone())
        {
          aliases.push(InternedPath::from(sibling.join(rel)));
        }
      }
    }
  }

  aliases
}

/// Mirrors a live present event on a symlink target or sibling alias into all
/// matching alias `DirectoryWatcher` snapshots so `collect_time_info_entries()`
/// stays fresh across platforms. Returns any newly discovered alias subdirs
/// that should be scanned.
#[inline(never)]
pub(super) fn mirror_present_to_symlink_aliases(
  manager: &WatcherManager,
  target_path: &InternedPath,
  entry: &PresentEntry,
) -> Vec<InternedPath> {
  let alias_paths = collect_symlink_alias_paths(manager, target_path);
  if alias_paths.is_empty() {
    return Vec::new();
  }

  let mut new_subdirs = Vec::new();
  for alias_path in alias_paths {
    let alias_norm = normalize_dir_path(&alias_path);
    let Some(alias_owner) = DirectoryWatcher::owner(&alias_path) else {
      continue;
    };

    if entry.is_dir {
      let should_record = manager
        .directories
        .get(&alias_owner)
        .is_some_and(|dw| dw.nested_watching && !dw.directories.contains(&alias_norm));
      if should_record
        && manager.record_discovered_directory(&alias_norm, entry.birthtime, entry.mtime, false)
      {
        new_subdirs.push(alias_norm);
      }
    } else if let Some(mut owner_dw) = manager.directories.get_mut(&alias_owner) {
      let removed_subdir = owner_dw.remove_subdir(&alias_norm);
      if let Some(mtime) = entry.mtime {
        owner_dw.set_file_time(&alias_path, mtime, false, false);
      }
      owner_dw.record_context_file_if_nested(&alias_path);
      owner_dw.scan_mut().record_live_update(&alias_path);
      drop(owner_dw);
      if removed_subdir {
        manager.handle_directory_not_dir(&alias_norm);
      }
    }
  }

  new_subdirs
}

/// Mirrors a removal inside a symlink target or sibling alias into all
/// matching alias `DirectoryWatcher` snapshots.
#[inline(never)]
pub(super) fn mirror_remove_to_symlink_aliases(
  manager: &WatcherManager,
  target_path: &InternedPath,
) {
  let alias_paths = collect_symlink_alias_paths(manager, target_path);
  for alias_path in alias_paths {
    let alias_norm = normalize_dir_path(&alias_path);
    let mut was_dir = false;
    if let Some(alias_owner) = DirectoryWatcher::owner(&alias_path) {
      manager.update_watcher(&alias_owner, |dw| {
        was_dir = dw.directories.contains(&alias_norm);
        dw.set_missing(&alias_path, false);
        dw.scan_mut().record_live_update(&alias_path);
        dw.scan_mut().record_live_update(&alias_norm);
      });
    }
    if was_dir || manager.directories.contains_key(&alias_norm) {
      manager.handle_directory_removed(&alias_norm);
    }
  }
}

/// When a canonical symlink target directory is removed from disk, demotes any
/// followed directory symlinks pointing to it so stale entries under the
/// symlink are cleared from `time_info`, returning their surviving parent
/// contexts to receive `Change`.
#[inline(never)]
pub(super) fn demote_dangling_symlink_aliases(
  manager: &WatcherManager,
  removed_dir: &InternedPath,
  forward_parents: &[InternedPath],
) -> Vec<InternedPath> {
  let mut surviving_parents = Vec::new();
  for parent in forward_parents {
    let is_alias = manager
      .directories
      .get(parent)
      .is_some_and(|dw| dw.routes().canonical_alias() == Some(removed_dir));
    if !is_alias {
      continue;
    }
    if let Some(owner) = DirectoryWatcher::owner(parent) {
      surviving_parents.push(owner.clone());
      let link_mtime = std::fs::symlink_metadata(os_dir_path(parent).as_ref())
        .ok()
        .as_ref()
        .and_then(metadata_mtime);
      if let Some(mut owner_dw) = manager.directories.get_mut(&owner) {
        owner_dw.remove_subdir(parent);
        if let Some(mtime) = link_mtime {
          owner_dw.set_file_time(parent, mtime, false, false);
          owner_dw.record_context_file_if_nested(parent);
        }
        owner_dw.scan_mut().record_live_update(parent);
      }
    }
    manager.handle_directory_not_dir(parent);
  }
  surviving_parents
}
