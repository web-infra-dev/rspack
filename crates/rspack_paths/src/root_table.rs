use std::{
  collections::{BTreeMap, BTreeSet},
  fmt,
  path::Path,
  sync::Arc,
};

use rustc_hash::FxHashMap;

use crate::{
  AssertUtf8, InternedPath, InternedPathDashMap, RootedPath, RootedPathDashMap, Utf8Component,
  Utf8Path, Utf8PathBuf, validate_root_name,
};

/// Errors produced when building a [`RootTable`] from invalid configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootTableError {
  InvalidRootName { name: String },
  NonAbsoluteRootPath { name: String, path: String },
}

impl fmt::Display for RootTableError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::InvalidRootName { name } => write!(
        f,
        "Invalid portable cache root name `{name}`: must be non-empty and cannot contain `\\0`, `/`, `\\`, `<`, or `>`"
      ),
      Self::NonAbsoluteRootPath { name, path } => write!(
        f,
        "Invalid portable cache root path `{path}` for root `{name}`: root path must be absolute"
      ),
    }
  }
}

impl std::error::Error for RootTableError {}

/// Warning emitted when a configured root lies inside a shorter ancestor root
/// and is discarded in favor of shortest-prefix matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlappingRootWarning {
  pub dropped_name: String,
  pub dropped_path: Utf8PathBuf,
  pub ancestor_name: String,
  pub ancestor_path: Utf8PathBuf,
}

struct RootCandidate {
  name: String,
  raw_path: Utf8PathBuf,
  canonical_path: Utf8PathBuf,
}

/// Bidirectional mapping between named portable roots and host paths.
#[derive(Debug, Default)]
pub struct RootTable {
  forward_prefixes: Vec<(Utf8PathBuf, Arc<str>)>,
  reverse_roots: FxHashMap<Arc<str>, Utf8PathBuf>,
  effective_root_names: BTreeSet<String>,
  to_rooted_cache: InternedPathDashMap<RootedPath>,
  from_rooted_cache: RootedPathDashMap<InternedPath>,
}

impl RootTable {
  /// Returns an empty [`RootTable`] whose conversions fall back to external paths.
  pub fn empty() -> Self {
    Self::default()
  }

  /// Builds a [`RootTable`] from `(root_name, root_path)` entries.
  ///
  /// Overlapping nested roots emit [`OverlappingRootWarning`] entries and keep
  /// the shortest ancestor prefix.
  pub fn new(
    roots: impl IntoIterator<Item = (String, Utf8PathBuf)>,
  ) -> Result<(Self, Vec<OverlappingRootWarning>), RootTableError> {
    let deduped: BTreeMap<String, Utf8PathBuf> = roots.into_iter().collect();
    if deduped.is_empty() {
      return Ok((Self::empty(), Vec::new()));
    }

    let mut candidates = Vec::with_capacity(deduped.len());
    for (name, path) in deduped {
      if !validate_root_name(&name) {
        return Err(RootTableError::InvalidRootName { name });
      }
      let raw_path = normalize_utf8_path(&path);
      if !raw_path.is_absolute() {
        return Err(RootTableError::NonAbsoluteRootPath {
          name,
          path: path.into_string(),
        });
      }
      let canonical_path = canonicalize_root_path(&raw_path);
      candidates.push(RootCandidate {
        name,
        raw_path,
        canonical_path,
      });
    }

    // Order shorter roots first so ancestor roots always win overlapping checks.
    candidates.sort_by(|a, b| {
      a.canonical_path
        .components()
        .count()
        .cmp(&b.canonical_path.components().count())
        .then_with(|| {
          a.raw_path
            .components()
            .count()
            .cmp(&b.raw_path.components().count())
        })
        .then_with(|| a.name.cmp(&b.name))
    });

    let mut accepted: Vec<RootCandidate> = Vec::with_capacity(candidates.len());
    let mut warnings = Vec::new();
    for candidate in candidates {
      if let Some(ancestor) = accepted.iter().find(|existing| {
        existing
          .canonical_path
          .starts_with(&candidate.canonical_path)
          || candidate
            .canonical_path
            .starts_with(&existing.canonical_path)
          || existing.raw_path.starts_with(&candidate.raw_path)
          || candidate.raw_path.starts_with(&existing.raw_path)
      }) {
        warnings.push(OverlappingRootWarning {
          dropped_name: candidate.name,
          dropped_path: candidate.raw_path,
          ancestor_name: ancestor.name.clone(),
          ancestor_path: ancestor.raw_path.clone(),
        });
        continue;
      }
      accepted.push(candidate);
    }

    let mut forward_prefixes = Vec::with_capacity(accepted.len() * 2);
    let mut reverse_roots = FxHashMap::default();
    let mut effective_root_names = BTreeSet::new();

    for entry in accepted {
      let name_arc: Arc<str> = Arc::from(entry.name.as_str());
      effective_root_names.insert(entry.name);
      forward_prefixes.push((entry.canonical_path.clone(), Arc::clone(&name_arc)));
      if entry.raw_path != entry.canonical_path {
        forward_prefixes.push((entry.raw_path, Arc::clone(&name_arc)));
      }
      reverse_roots.insert(name_arc, entry.canonical_path);
    }

    forward_prefixes.sort_by(|(a, name_a), (b, name_b)| {
      a.components()
        .count()
        .cmp(&b.components().count())
        .then_with(|| a.as_str().cmp(b.as_str()))
        .then_with(|| name_a.cmp(name_b))
    });

    Ok((
      Self {
        forward_prefixes,
        reverse_roots,
        effective_root_names,
        to_rooted_cache: InternedPathDashMap::default(),
        from_rooted_cache: RootedPathDashMap::default(),
      },
      warnings,
    ))
  }

  /// Returns `true` when no effective roots are configured.
  #[inline]
  pub fn is_empty(&self) -> bool {
    self.effective_root_names.is_empty()
  }

  /// Returns the deduplicated, non-overlapping set of active root names.
  #[inline]
  pub fn effective_root_names(&self) -> &BTreeSet<String> {
    &self.effective_root_names
  }

  /// Returns `true` if `root_name` is present in this table.
  #[inline]
  pub fn contains_root(&self, root_name: &str) -> bool {
    self.reverse_roots.contains_key(root_name)
  }

  /// Returns the canonical host path for `root_name`, if present.
  #[inline]
  pub fn root_path(&self, root_name: &str) -> Option<&Utf8Path> {
    self.reverse_roots.get(root_name).map(Utf8PathBuf::as_path)
  }

  /// Returns `true` if `path` matches any configured root directory (raw or canonical).
  pub fn is_root_path(&self, path: &Utf8Path) -> bool {
    if self.is_empty() {
      return false;
    }
    let normalized = normalize_utf8_path(path);
    self
      .forward_prefixes
      .iter()
      .any(|(prefix, _)| prefix == &normalized)
  }

  /// Converts a host [`Path`] into a [`RootedPath`].
  pub fn to_rooted(&self, path: &Path) -> RootedPath {
    let utf8 = path.assert_utf8();
    let normalized = normalize_utf8_path(utf8);
    if self.is_empty() {
      return RootedPath::from_external_str(normalized.as_str());
    }

    for (prefix, root_name) in &self.forward_prefixes {
      if let Ok(rel) = normalized.strip_prefix(prefix) {
        let rel_posix = utf8_relative_to_posix(rel);
        return RootedPath::new_rooted(root_name, &rel_posix);
      }
    }

    RootedPath::from_external_str(normalized.as_str())
  }

  /// Converts an [`InternedPath`] into a [`RootedPath`], caching hits per session.
  pub fn to_rooted_interned(&self, path: &InternedPath) -> RootedPath {
    if self.is_empty() {
      return self.to_rooted(path.as_path());
    }
    if let Some(cached) = self.to_rooted_cache.get(path) {
      return cached.clone();
    }
    let rooted = self.to_rooted(path.as_path());
    self.to_rooted_cache.insert(path.clone(), rooted.clone());
    rooted
  }

  /// Resolves a [`RootedPath`] back into an OS [`InternedPath`].
  ///
  /// # Panics
  ///
  /// Panics if `path` refers to a root name missing from this table.
  pub fn from_rooted(&self, path: &RootedPath) -> InternedPath {
    if self.is_empty()
      && let Some(external) = path.external_path()
    {
      return InternedPath::from(external);
    }
    if let Some(cached) = self.from_rooted_cache.get(path) {
      return cached.clone();
    }

    let resolved = if let Some(root_name) = path.root_name() {
      let base = self
        .reverse_roots
        .get(root_name)
        .unwrap_or_else(|| panic!("unknown root name `{root_name}` in RootTable"));
      let rel = path
        .relative_path()
        .expect("rooted path must have relative component");
      InternedPath::from(join_posix_relative(base, rel))
    } else {
      let external = path
        .external_path()
        .expect("external path must have absolute component");
      InternedPath::from(external)
    };

    self
      .from_rooted_cache
      .insert(path.clone(), resolved.clone());
    resolved
  }

  /// Resolves a [`RootedPath`] back into an owned [`Utf8PathBuf`].
  pub fn from_rooted_utf8(&self, path: &RootedPath) -> Utf8PathBuf {
    self.from_rooted(path).assert_utf8().to_path_buf()
  }
}

fn normalize_utf8_path(path: &Utf8Path) -> Utf8PathBuf {
  #[cfg(windows)]
  let stripped = crate::strip_dos_device_path_prefix(path.as_str());
  #[cfg(not(windows))]
  let stripped = std::borrow::Cow::Borrowed(path.as_str());

  let mut out = Utf8PathBuf::new();
  let mut has_root_or_prefix = false;

  for component in Utf8Path::new(stripped.as_ref()).components() {
    match component {
      Utf8Component::Prefix(prefix) => {
        has_root_or_prefix = true;
        let prefix_str = prefix.as_str();
        #[cfg(windows)]
        if let [drive, b':'] = prefix_str.as_bytes()
          && drive.is_ascii_alphabetic()
        {
          let upper = [drive.to_ascii_uppercase(), b':'];
          let upper_str = std::str::from_utf8(&upper).expect("ASCII drive prefix");
          out.push(upper_str);
          continue;
        }
        out.push(prefix_str);
      }
      Utf8Component::RootDir => {
        has_root_or_prefix = true;
        out.push(std::path::MAIN_SEPARATOR_STR);
      }
      Utf8Component::CurDir => {}
      Utf8Component::ParentDir => {
        if matches!(out.components().next_back(), Some(Utf8Component::Normal(_))) {
          out.pop();
        } else if !has_root_or_prefix {
          out.push("..");
        }
      }
      Utf8Component::Normal(segment) => {
        out.push(segment);
      }
    }
  }

  out
}

fn canonicalize_root_path(raw: &Utf8Path) -> Utf8PathBuf {
  #[cfg(not(target_family = "wasm"))]
  {
    if let Ok(canonical) = std::fs::canonicalize(raw.as_std_path())
      && let Ok(utf8) = Utf8PathBuf::from_path_buf(canonical)
    {
      return normalize_utf8_path(&utf8);
    }
  }
  raw.to_path_buf()
}

fn utf8_relative_to_posix(rel: &Utf8Path) -> String {
  let mut out = String::with_capacity(rel.as_str().len());
  for component in rel.components() {
    if let Utf8Component::Normal(segment) = component {
      if !out.is_empty() {
        out.push('/');
      }
      out.push_str(segment);
    }
  }
  out
}

fn join_posix_relative(base: &Utf8Path, rel: &str) -> Utf8PathBuf {
  if rel.is_empty() {
    return base.to_path_buf();
  }
  let mut out = base.to_path_buf();
  for segment in rel.split('/') {
    if !segment.is_empty() {
      out.push(segment);
    }
  }
  out
}
