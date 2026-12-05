#[cfg(windows)]
use std::borrow::Cow;
use std::sync::Arc;

use rspack_cacheable::{
  Error as CacheableError, ProjectRoots, Result as CacheableResult, RootedPath,
};
use rspack_paths::{InternedPath, InternedPathDashSet, Utf8Component, Utf8Path, Utf8PathBuf};
use rspack_util::node_path::NodePath;
use rustc_hash::FxHashMap;

use crate::{InfrastructureLogger, Logger};

/// Maps host absolute paths to named logical project roots and resolves them back on decode.
#[derive(Debug)]
pub struct ProjectRootTable {
  matchers: Vec<(Utf8PathBuf, String)>,
  by_name: FxHashMap<String, Utf8PathBuf>,
  logger: Option<Arc<InfrastructureLogger>>,
  reported_external_paths: InternedPathDashSet,
}

impl ProjectRootTable {
  /// Constructs a validated `ProjectRootTable` from `(root_name, abs_path)` pairs.
  pub fn new<I, N, P>(
    roots: I,
    logger: Option<Arc<InfrastructureLogger>>,
  ) -> rspack_error::Result<Self>
  where
    I: IntoIterator<Item = (N, P)>,
    N: Into<String>,
    P: Into<Utf8PathBuf>,
  {
    let mut matchers: Vec<(Utf8PathBuf, String)> = Vec::new();
    let mut by_name: FxHashMap<String, Utf8PathBuf> = FxHashMap::default();

    for (raw_name, raw_path) in roots {
      let name = raw_name.into();
      validate_root_name(&name)?;
      if by_name.contains_key(&name) {
        return Err(rspack_error::error!(
          "Duplicate project root name \"{name}\" in cache.portable.projectRoots"
        ));
      }

      let raw_path = raw_path.into();
      if !raw_path.is_absolute() {
        return Err(rspack_error::error!(
          "Project root \"{name}\" must be an absolute path, got \"{raw_path}\""
        ));
      }

      let normalized = normalize_for_matching(&raw_path);
      if let Some((_, existing_name)) = matchers
        .iter()
        .find(|(existing, _)| existing == &normalized)
      {
        return Err(rspack_error::error!(
          "Project roots \"{existing_name}\" and \"{name}\" map to the same path \"{normalized}\""
        ));
      }

      matchers.push((normalized.clone(), name.clone()));
      by_name.insert(name.clone(), normalized.clone());

      if let Ok(canonical) = std::fs::canonicalize(&normalized)
        && let Ok(canonical) = Utf8PathBuf::from_path_buf(canonical)
      {
        let canonical = normalize_for_matching(&canonical);
        if canonical != normalized {
          if let Some((_, existing_name)) =
            matchers.iter().find(|(existing, _)| existing == &canonical)
            && existing_name != &name
          {
            return Err(rspack_error::error!(
              "Project roots \"{existing_name}\" and \"{name}\" map to the same canonical path \"{canonical}\""
            ));
          }
          matchers.push((canonical, name));
        }
      }
    }

    matchers.sort_by(|(a, _), (b, _)| {
      b.components()
        .count()
        .cmp(&a.components().count())
        .then_with(|| b.as_str().len().cmp(&a.as_str().len()))
    });

    Ok(Self {
      matchers,
      by_name,
      logger,
      reported_external_paths: InternedPathDashSet::default(),
    })
  }

  /// Re-roots an absolute path to `RootedPath { root, rel_path }`.
  ///
  /// Non-absolute paths return `None` silently. Unmatched absolute paths emit one deduplicated
  /// warning and return `None`.
  pub fn re_root(&self, path: &Utf8Path) -> Option<RootedPath> {
    if !path.is_absolute() {
      return None;
    }

    let candidate = normalize_for_matching(path);
    for (matcher_root, root_name) in &self.matchers {
      if let Ok(stripped) = candidate.strip_prefix(matcher_root) {
        let mut rel_path = String::new();
        for component in stripped.components() {
          match component {
            Utf8Component::Normal(seg) => {
              if !rel_path.is_empty() {
                rel_path.push('/');
              }
              rel_path.push_str(seg);
            }
            Utf8Component::CurDir => {}
            _ => return None,
          }
        }
        return Some(RootedPath {
          root: root_name.clone(),
          rel_path,
        });
      }
    }

    if self
      .reported_external_paths
      .insert(InternedPath::from(path))
      && let Some(logger) = &self.logger
    {
      logger.warn(format!(
        "Path \"{path}\" is outside all configured cache.portable.projectRoots and cannot be made portable. Add an enclosing directory to cache.portable.projectRoots to make this cache entry portable.",
      ));
    }
    None
  }

  /// Formats `path` as `<rootName>/rel/path` (or `<rootName>` for the root itself) when rooted,
  /// otherwise preserving its string spelling.
  pub fn format_path(&self, path: &Utf8Path) -> String {
    if let Some(RootedPath { root, rel_path }) = self.re_root(path) {
      if rel_path.is_empty() {
        format!("<{root}>")
      } else {
        format!("<{root}>/{rel_path}")
      }
    } else {
      path.as_str().to_owned()
    }
  }

  /// Resolves a `RootedPath` back into a host absolute `Utf8PathBuf`.
  pub fn resolve(&self, path: &RootedPath) -> CacheableResult<Utf8PathBuf> {
    let base = self
      .by_name
      .get(path.root.as_str())
      .ok_or_else(|| CacheableError::MissingProjectRoot(path.root.clone()))?;
    let rel_path = path.rel_path.as_str();
    if rel_path.is_empty() {
      return Ok(base.clone());
    }
    if rel_path.starts_with('/') || rel_path.starts_with('\\') {
      return Err(CacheableError::InvalidRootedPath(
        "relative path must not start with a separator",
      ));
    }

    let mut out = base.clone();
    for seg in rel_path.split('/') {
      if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') || seg.contains('\0') {
        return Err(CacheableError::InvalidRootedPath(
          "invalid relative segment in rooted path",
        ));
      }
      let mut components = Utf8Path::new(seg).components();
      if !matches!(components.next(), Some(Utf8Component::Normal(_))) || components.next().is_some()
      {
        return Err(CacheableError::InvalidRootedPath(
          "invalid relative segment in rooted path",
        ));
      }
      out.push(seg);
    }
    Ok(out)
  }
}

impl ProjectRoots for ProjectRootTable {
  fn re_root(&self, path: &Utf8Path) -> Option<RootedPath> {
    Self::re_root(self, path)
  }

  fn resolve(&self, path: &RootedPath) -> CacheableResult<Utf8PathBuf> {
    Self::resolve(self, path)
  }
}

fn validate_root_name(name: &str) -> rspack_error::Result<()> {
  if name.is_empty()
    || !name
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'.' | b'-'))
  {
    return Err(rspack_error::error!(
      "Invalid project root name \"{name}\": expected non-empty ASCII characters [A-Za-z0-9_@.-]"
    ));
  }
  Ok(())
}

fn normalize_for_matching(path: &Utf8Path) -> Utf8PathBuf {
  #[cfg(windows)]
  {
    let stripped = rspack_paths::strip_dos_device_path_prefix(path.as_str());
    let normalized_drive = uppercase_windows_drive(stripped);
    Utf8Path::new(normalized_drive.as_ref())
      .node_normalize()
      .components()
      .collect()
  }
  #[cfg(not(windows))]
  {
    path.node_normalize().components().collect()
  }
}

#[cfg(windows)]
fn uppercase_windows_drive(path: Cow<'_, str>) -> Cow<'_, str> {
  let bytes = path.as_bytes();
  if bytes.len() >= 2 && bytes[0].is_ascii_lowercase() && bytes[1] == b':' {
    let mut owned = path.into_owned();
    // SAFETY: byte 0 is ASCII lowercase, so uppercasing preserves valid UTF-8.
    unsafe {
      owned.as_bytes_mut()[0] = owned.as_bytes()[0].to_ascii_uppercase();
    }
    Cow::Owned(owned)
  } else {
    path
  }
}
