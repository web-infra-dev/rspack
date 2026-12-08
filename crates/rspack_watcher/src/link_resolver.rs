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
        normalize_dir_path(&InternedPath::from(
          parent_resolved[0].as_path().join(file_name),
        ))
      } else {
        norm.clone()
      }
    } else {
      norm.clone()
    };

    match std::fs::read_link(os_dir_path(&real_file)) {
      Ok(link_content) => {
        let link_content = strip_windows_verbatim(link_content);
        let (target, link_hops) = self.resolve_link_target(&parent_resolved[0], &link_content);

        let mut merged = Vec::with_capacity(2 + link_hops.len() + parent_resolved.len());
        let mut seen = InternedPathSet::default();
        seen.insert(target.clone());
        merged.push(target);

        for hop in link_hops {
          if seen.insert(hop.clone()) {
            merged.push(hop);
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

  /// Evaluates `link_content` segment-by-segment so each symlink component is resolved
  /// before any following `..` (`Component::ParentDir`) is applied.
  fn resolve_link_target(
    &mut self,
    base: &InternedPath,
    link_content: &Path,
  ) -> (InternedPath, Vec<InternedPath>) {
    let mut current = base.clone();
    let mut prefix_root: Option<PathBuf> = None;
    let mut hops = Vec::new();
    let mut seen = InternedPathSet::default();

    for comp in link_content.components() {
      match comp {
        Component::Prefix(prefix) => {
          let buf = PathBuf::from(prefix.as_os_str());
          prefix_root = Some(buf.clone());
          current = normalize_dir_path(&InternedPath::from(buf));
        }
        Component::RootDir => {
          let mut root = prefix_root.take().unwrap_or_else(|| {
            let mut base_prefix = PathBuf::new();
            if let Some(Component::Prefix(p)) = base.as_path().components().next() {
              base_prefix.push(p.as_os_str());
            }
            base_prefix
          });
          root.push(Component::RootDir.as_os_str());
          current = normalize_dir_path(&InternedPath::from(root));
        }
        Component::CurDir => {}
        Component::ParentDir => {
          if let Some(parent) = current.parent() {
            current = normalize_dir_path(&InternedPath::from(parent));
          }
        }
        Component::Normal(seg) => {
          let next = normalize_dir_path(&InternedPath::from(current.as_path().join(seg)));
          let step = self.resolve(&next);
          current = step[0].clone();
          for hop in step.iter().skip(1) {
            if seen.insert(hop.clone()) {
              hops.push(hop.clone());
            }
          }
        }
      }
    }

    (current, hops)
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
