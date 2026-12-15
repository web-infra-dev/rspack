use std::sync::Arc;

use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathMap, InternedPathSet, Utf8Component as Component,
  Utf8Path as Path, Utf8PathBuf as PathBuf,
};

use crate::watcher_manager::{normalize_dir_path, os_dir_path};

pub(crate) enum LinkResolution {
  File(InternedPath),
  /// Keep watching the target path so a later file creation reaches the alias.
  Dangling(InternedPath),
  Directory(std::fs::Metadata),
  Untracked,
}

impl LinkResolution {
  pub(crate) fn file_target(self) -> Option<InternedPath> {
    match self {
      Self::File(target) | Self::Dangling(target) => Some(target),
      Self::Directory(_) | Self::Untracked => None,
    }
  }
}

/// Resolves logical paths through symlinks into `[real_target, ...hops]`,
/// matching Watchpack's `LinkResolver` with cycle protection and per-`watch()` caching.
#[derive(Default)]
pub struct LinkResolver {
  cache: InternedPathMap<Arc<[InternedPath]>>,
  visiting: InternedPathSet,
  loop_cuts: usize,
}

impl LinkResolver {
  /// Resolve the link text independently of the target's existence. Both scans
  /// and live events must retain the same alias while the target is absent.
  pub(crate) fn resolve_context_link(&mut self, path: &InternedPath) -> LinkResolution {
    let Some(parent) = path.parent() else {
      return LinkResolution::Untracked;
    };
    let real_dir = self.resolve(&InternedPath::from(parent));
    let resolved = self.resolve(path);
    let target = &resolved[0];
    // Skip links into their own directory and links back up the tree.
    if target.parent() == Some(real_dir[0].as_path()) || real_dir[0].starts_with(target.as_path()) {
      return LinkResolution::Untracked;
    }

    match std::fs::metadata(os_dir_path(path).as_ref()) {
      Ok(meta) if meta.is_file() => LinkResolution::File(target.clone()),
      Ok(meta) if meta.is_dir() => LinkResolution::Directory(meta),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
        LinkResolution::Dangling(target.clone())
      }
      _ => LinkResolution::Untracked,
    }
  }

  pub fn resolve(&mut self, path: &InternedPath) -> Arc<[InternedPath]> {
    let norm = normalize_dir_path(path);
    if let Some(cached) = self.cache.get(&norm) {
      return Arc::clone(cached);
    }
    if !self.visiting.insert(norm.clone()) {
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

    match std::fs::read_link(os_dir_path(&real_file).as_ref()) {
      Ok(link_content) => {
        let link_content = strip_windows_verbatim(link_content.assert_utf8());
        let (target, link_hops) = self.resolve_link_target(&parent_resolved[0], &link_content);

        let mut merged = Vec::with_capacity(2 + link_hops.len() + parent_resolved.len());
        merged.push(target);

        for hop in link_hops {
          push_unique(&mut merged, hop);
        }
        push_unique(&mut merged, real_file);
        for hop in parent_resolved.iter().skip(1) {
          push_unique(&mut merged, hop.clone());
        }
        Arc::from(merged)
      }
      Err(_) => {
        if parent_resolved.len() == 1 && self.loop_cuts == 0 {
          return Arc::from([real_file]);
        }
        let mut merged = Vec::with_capacity(parent_resolved.len() + 1);
        merged.push(real_file);
        // When parent resolution stopped at a symlink (e.g. a loop entry),
        // `parent_resolved[0]` is itself a link that contributes to this path.
        let loop_entry = &parent_resolved[0];
        if self.loop_cuts > 0 && std::fs::read_link(os_dir_path(loop_entry).as_ref()).is_ok() {
          push_unique(&mut merged, loop_entry.clone());
        }
        for hop in parent_resolved.iter().skip(1) {
          push_unique(&mut merged, hop.clone());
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

    for comp in link_content.components() {
      match comp {
        Component::Prefix(prefix) => {
          let buf = PathBuf::from(prefix.as_str());
          prefix_root = Some(buf.clone());
          current = normalize_dir_path(&InternedPath::from(buf));
        }
        Component::RootDir => {
          let mut root = prefix_root.take().unwrap_or_else(|| {
            let mut base_prefix = PathBuf::new();
            if let Some(Component::Prefix(p)) = base.as_path().components().next() {
              base_prefix.push(p.as_str());
            }
            base_prefix
          });
          root.push(Component::RootDir.as_str());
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
            push_unique(&mut hops, hop.clone());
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

fn push_unique(out: &mut Vec<InternedPath>, path: InternedPath) {
  if !out.contains(&path) {
    out.push(path);
  }
}

pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
  #[cfg(windows)]
  {
    let raw = path.as_str();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
      return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
      return PathBuf::from(stripped);
    }
  }
  path
}
