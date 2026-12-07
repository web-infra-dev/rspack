use std::{
  path::{Component, Path, PathBuf},
  sync::Arc,
};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use crate::watcher_manager::{normalize_dir_path, os_dir_path};

const MAX_SYMLINK_DEPTH: usize = 64;

/// Resolves logical paths through symlinks into `[real_target, ...hops]`,
/// matching Watchpack's `LinkResolver` with cycle protection and per-`watch()` caching.
#[derive(Default)]
pub(crate) struct LinkResolver {
  cache: InternedPathMap<Arc<[InternedPath]>>,
  visiting: InternedPathSet,
}

impl LinkResolver {
  pub(crate) fn resolve(&mut self, path: &InternedPath) -> Arc<[InternedPath]> {
    let norm = normalize_dir_path(path);
    if let Some(cached) = self.cache.get(&norm) {
      return Arc::clone(cached);
    }
    if self.visiting.len() >= MAX_SYMLINK_DEPTH || !self.visiting.insert(norm.clone()) {
      return Arc::from([norm]);
    }

    let result = self.resolve_uncached(&norm);
    self.visiting.remove(&norm);
    self.cache.insert(norm, Arc::clone(&result));
    result
  }

  fn resolve_uncached(&mut self, norm: &InternedPath) -> Arc<[InternedPath]> {
    let Some(parent) = norm.parent() else {
      return Arc::from([norm.clone()]);
    };

    let parent_path = normalize_dir_path(&InternedPath::from(parent));
    let parent_resolved = self.resolve(&parent_path);

    let real_file = if parent_resolved[0] != parent_path {
      if let Some(file_name) = norm.file_name() {
        let joined = lexical_join_and_normalize(parent_resolved[0].as_path(), Path::new(file_name));
        normalize_dir_path(&InternedPath::from(joined))
      } else {
        norm.clone()
      }
    } else {
      norm.clone()
    };

    match std::fs::read_link(os_dir_path(&real_file)) {
      Ok(link_content) => {
        let link_content = strip_windows_verbatim(link_content);
        let resolved_link = if link_content.is_absolute() {
          lexical_normalize(&link_content)
        } else {
          lexical_join_and_normalize(parent_resolved[0].as_path(), &link_content)
        };
        let resolved_link = normalize_dir_path(&InternedPath::from(resolved_link));
        let link_resolved = self.resolve(&resolved_link);

        let mut merged = Vec::with_capacity(1 + link_resolved.len() + parent_resolved.len());
        let mut seen = InternedPathSet::default();
        let target = link_resolved[0].clone();
        seen.insert(target.clone());
        merged.push(target);

        for hop in link_resolved.iter().skip(1) {
          if seen.insert(hop.clone()) {
            merged.push(hop.clone());
          }
        }
        if seen.insert(real_file.clone()) {
          merged.push(real_file);
        }
        for hop in parent_resolved.iter().skip(1) {
          if seen.insert(hop.clone()) {
            merged.push(hop.clone());
          }
        }
        Arc::from(merged)
      }
      Err(_) => {
        let mut merged = Vec::with_capacity(parent_resolved.len());
        let mut seen = InternedPathSet::default();
        seen.insert(real_file.clone());
        merged.push(real_file);
        for hop in parent_resolved.iter().skip(1) {
          if seen.insert(hop.clone()) {
            merged.push(hop.clone());
          }
        }
        Arc::from(merged)
      }
    }
  }
}

fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
  #[cfg(windows)]
  {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
      return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
      return PathBuf::from(stripped);
    }
  }
  path
}

fn lexical_join_and_normalize(base: &Path, rel: &Path) -> PathBuf {
  if rel.is_absolute() {
    return lexical_normalize(rel);
  }
  let mut joined = base.to_path_buf();
  joined.push(rel);
  lexical_normalize(&joined)
}

fn lexical_normalize(path: &Path) -> PathBuf {
  let mut parts: Vec<Component<'_>> = Vec::new();
  for comp in path.components() {
    match comp {
      Component::Prefix(_) | Component::RootDir => {
        if matches!(comp, Component::Prefix(_)) {
          parts.clear();
        }
        parts.push(comp);
      }
      Component::CurDir => {}
      Component::ParentDir => {
        if matches!(parts.last(), Some(Component::Normal(_))) {
          parts.pop();
        } else if !matches!(
          parts.last(),
          Some(Component::RootDir | Component::Prefix(_))
        ) {
          parts.push(comp);
        }
      }
      Component::Normal(_) => parts.push(comp),
    }
  }
  if parts.is_empty() {
    PathBuf::from(".")
  } else {
    parts.into_iter().collect()
  }
}
