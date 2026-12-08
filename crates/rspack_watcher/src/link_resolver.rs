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
pub struct LinkResolver {
  cache: InternedPathMap<Arc<[InternedPath]>>,
  visiting: InternedPathSet,
  loop_cuts: usize,
}

impl LinkResolver {
  pub fn resolve(&mut self, path: &InternedPath) -> Arc<[InternedPath]> {
    let norm = normalize_dir_path(path);
    if let Some(cached) = self.cache.get(&norm) {
      return Arc::clone(cached);
    }
    if self.visiting.len() >= MAX_SYMLINK_DEPTH || !self.visiting.insert(norm.clone()) {
      self.loop_cuts += 1;
      return Arc::from([norm]);
    }

    let cuts_before = self.loop_cuts;
    let result = self.resolve_uncached(&norm);
    self.visiting.remove(&norm);
    // Avoid caching partial results computed while cutting a symlink loop;
    // only the outermost frame (or non-loop paths) observes all hops in the cycle.
    if self.loop_cuts == cuts_before || self.visiting.is_empty() {
      self.cache.insert(norm, Arc::clone(&result));
    }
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
        let mut merged = Vec::with_capacity(parent_resolved.len() + 1);
        let mut seen = InternedPathSet::default();
        seen.insert(real_file.clone());
        merged.push(real_file);
        // When parent resolution stopped at a symlink (e.g. a loop entry),
        // `parent_resolved[0]` is itself a link that contributes to this path.
        let loop_entry = &parent_resolved[0];
        if std::fs::read_link(os_dir_path(loop_entry)).is_ok() && seen.insert(loop_entry.clone()) {
          merged.push(loop_entry.clone());
        }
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
  #[cfg(not(windows))]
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

  #[cfg(windows)]
  fn resolve_link_target(
    &mut self,
    base: &InternedPath,
    link_content: &Path,
  ) -> (InternedPath, Vec<InternedPath>) {
    let normalized = normalize_dir_path(&InternedPath::from(lexical_join_and_normalize(
      base.as_path(),
      link_content,
    )));
    let resolved = self.resolve(&normalized);
    (resolved[0].clone(), resolved[1..].to_vec())
  }
}

#[cfg(windows)]
fn lexical_join_and_normalize(base: &Path, rel: &Path) -> PathBuf {
  let path = if rel.is_absolute() {
    rel.to_path_buf()
  } else {
    let mut joined = base.to_path_buf();
    joined.push(rel);
    joined
  };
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
