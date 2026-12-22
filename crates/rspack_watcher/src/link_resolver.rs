use std::sync::Arc;

use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathMap, InternedPathSet, Utf8Component as Component,
  Utf8Path as Path, Utf8PathBuf as PathBuf,
};

use crate::paths::{normalize_dir_path, os_dir_path};

#[derive(Clone)]
pub(crate) struct ResolvedLink {
  pub(crate) paths: Arc<[InternedPath]>,
  pub(crate) requires_dir: bool,
  pub(crate) broken_parent_dir: bool,
  pub(crate) cut_loop: bool,
}

/// Resolves logical paths through symlinks into `[real_target, ...hops]`,
/// matching Watchpack's `LinkResolver` with cycle protection and per-`watch()` caching.
#[derive(Default)]
pub struct LinkResolver {
  cache: InternedPathMap<ResolvedLink>,
  visiting: InternedPathSet,
  loop_cuts: usize,
}

impl LinkResolver {
  pub fn resolve(&mut self, path: &InternedPath) -> Arc<[InternedPath]> {
    self.resolve_detailed(path).paths
  }

  /// Resolves `path` together with POSIX reachability constraints collected while
  /// walking the symlink chain (`requires_dir` on the final component, and
  /// `broken_parent_dir` if any `..` stepped out of a missing/non-directory path).
  pub(crate) fn resolve_detailed(&mut self, path: &InternedPath) -> ResolvedLink {
    let norm = normalize_dir_path(path);
    if let Some(cached) = self.cache.get(&norm) {
      return cached.clone();
    }
    if !self.visiting.insert(norm.clone()) {
      self.loop_cuts += 1;
      return ResolvedLink {
        paths: Arc::from([norm]),
        requires_dir: false,
        broken_parent_dir: false,
        cut_loop: true,
      };
    }

    let cuts_before = self.loop_cuts;
    let resolved = self.resolve_uncached(&norm);
    self.visiting.remove(&norm);
    // Avoid caching partial results computed while cutting a symlink loop;
    // only the outermost frame (or non-loop paths) observes all hops in the cycle.
    if self.loop_cuts == cuts_before || self.visiting.is_empty() {
      self.cache.insert(norm, resolved.clone());
    }
    resolved
  }

  fn resolve_uncached(&mut self, norm: &InternedPath) -> ResolvedLink {
    let Some(parent) = norm.parent() else {
      return ResolvedLink {
        paths: Arc::from([norm.clone()]),
        requires_dir: false,
        broken_parent_dir: false,
        cut_loop: false,
      };
    };

    let parent_path = normalize_dir_path(&InternedPath::from(parent));
    let parent_resolved = self.resolve_detailed(&parent_path);

    let real_file = if parent_resolved.paths[0] != parent_path {
      if let Some(file_name) = norm.file_name() {
        normalize_dir_path(&InternedPath::from(
          parent_resolved.paths[0].as_path().join(file_name),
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
        let (target, link_hops, target_requires_dir, target_broken_parent, target_cut_loop) =
          self.resolve_link_target(&parent_resolved.paths[0], &link_content);

        let mut merged = Vec::with_capacity(2 + link_hops.len() + parent_resolved.paths.len());
        merged.push(target);

        for hop in link_hops {
          push_unique(&mut merged, hop);
        }
        push_unique(&mut merged, real_file);
        for hop in parent_resolved.paths.iter().skip(1) {
          push_unique(&mut merged, hop.clone());
        }
        ResolvedLink {
          paths: Arc::from(merged),
          requires_dir: target_requires_dir,
          broken_parent_dir: parent_resolved.broken_parent_dir || target_broken_parent,
          cut_loop: target_cut_loop,
        }
      }
      Err(_) => {
        if parent_resolved.paths.len() == 1 && !parent_resolved.cut_loop {
          return ResolvedLink {
            paths: Arc::from([real_file]),
            requires_dir: false,
            broken_parent_dir: parent_resolved.broken_parent_dir,
            cut_loop: false,
          };
        }
        let mut merged = Vec::with_capacity(parent_resolved.paths.len() + 1);
        merged.push(real_file);
        // When parent resolution stopped at a symlink (e.g. a loop entry),
        // `parent_resolved.paths[0]` is itself a link that contributes to this path.
        let loop_entry = &parent_resolved.paths[0];
        if parent_resolved.cut_loop && std::fs::read_link(os_dir_path(loop_entry).as_ref()).is_ok()
        {
          push_unique(&mut merged, loop_entry.clone());
        }
        for hop in parent_resolved.paths.iter().skip(1) {
          push_unique(&mut merged, hop.clone());
        }
        ResolvedLink {
          paths: Arc::from(merged),
          requires_dir: false,
          broken_parent_dir: parent_resolved.broken_parent_dir,
          cut_loop: false,
        }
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
  ) -> (InternedPath, Vec<InternedPath>, bool, bool, bool) {
    let mut current = base.clone();
    let mut prefix_root: Option<PathBuf> = None;
    let mut hops = Vec::new();
    let trailing_dir = has_trailing_dir_component(link_content.as_str());
    let mut last_step_requires_dir = false;
    let mut broken_parent_dir = false;
    let mut last_step_cut_loop = false;

    for comp in link_content.components() {
      match comp {
        Component::Prefix(prefix) => {
          last_step_requires_dir = false;
          last_step_cut_loop = false;
          let buf = PathBuf::from(prefix.as_str());
          prefix_root = Some(buf.clone());
          current = normalize_dir_path(&InternedPath::from(buf));
        }
        Component::RootDir => {
          last_step_requires_dir = false;
          last_step_cut_loop = false;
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
          last_step_requires_dir = false;
          last_step_cut_loop = false;
          if !current.as_path().is_dir() {
            broken_parent_dir = true;
          }
          if let Some(parent) = current.parent() {
            current = normalize_dir_path(&InternedPath::from(parent));
          }
        }
        Component::Normal(seg) => {
          let next = normalize_dir_path(&InternedPath::from(current.as_path().join(seg)));
          let step = self.resolve_detailed(&next);
          current = step.paths[0].clone();
          last_step_requires_dir = step.requires_dir;
          broken_parent_dir |= step.broken_parent_dir;
          last_step_cut_loop = step.cut_loop;
          for hop in step.paths.iter().skip(1) {
            push_unique(&mut hops, hop.clone());
          }
        }
      }
    }

    (
      current,
      hops,
      trailing_dir || last_step_requires_dir,
      broken_parent_dir,
      last_step_cut_loop,
    )
  }

  #[cfg(windows)]
  fn resolve_link_target(
    &mut self,
    base: &InternedPath,
    link_content: &Path,
  ) -> (InternedPath, Vec<InternedPath>, bool, bool, bool) {
    let normalized = normalize_dir_path(&InternedPath::from(lexical_join_and_normalize(
      base.as_path(),
      link_content,
    )));
    let resolved = self.resolve_detailed(&normalized);
    (
      resolved.paths[0].clone(),
      resolved.paths[1..].to_vec(),
      resolved.requires_dir,
      resolved.broken_parent_dir,
      resolved.cut_loop,
    )
  }
}

#[cfg(not(windows))]
fn has_trailing_dir_component(raw: &str) -> bool {
  let tail = match raw.rfind('/') {
    Some(idx) => &raw[idx + 1..],
    None => raw,
  };
  matches!(tail, "" | "." | "..")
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
