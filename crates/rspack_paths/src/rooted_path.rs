use std::{
  collections::{HashMap, HashSet},
  fmt::{self, Debug, Display},
  hash::{BuildHasherDefault, Hash, Hasher},
  path::Path,
};

use dashmap::{DashMap, DashSet};
use indexmap::{IndexMap, IndexSet};
#[cfg(feature = "cacheable")]
use rspack_cacheable::cacheable;
use rspack_intern::{InternSliceStorage, InternedSlice, SliceInternable};
use rustc_hash::FxHasher;
use ustr::IdentityHasher;

use crate::{InternedPath, RootTable};

const STACK_BUF_SIZE: usize = 512;

/// Validates a root name used in [`RootTable`] and [`RootedPath`].
///
/// Root names must be non-empty and cannot contain NUL bytes, path separators,
/// or `<` / `>`, which would conflict with the internal encoding or `<root>/path`
/// display syntax.
pub fn validate_root_name(name: &str) -> bool {
  !name.is_empty()
    && !name
      .bytes()
      .any(|b| matches!(b, b'\0' | b'/' | b'\\' | b'<' | b'>'))
}

fn has_drive_prefix(path: &str) -> bool {
  let bytes = path.as_bytes();
  bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_relative_path(rel: &str) -> Result<String, &'static str> {
  if rel.as_bytes().contains(&b'\0') {
    return Err("relative path cannot contain NUL byte");
  }
  if rel.starts_with('/') || rel.starts_with('\\') {
    return Err("relative path must not start with a path separator");
  }
  if has_drive_prefix(rel) {
    return Err("relative path must not contain a drive prefix");
  }

  let mut segments: Vec<&str> = Vec::new();
  for segment in rel.split(['/', '\\']) {
    match segment {
      "" | "." => {}
      ".." => {
        if segments.pop().is_none() {
          return Err("relative path escapes root");
        }
      }
      normal => segments.push(normal),
    }
  }
  Ok(segments.join("/"))
}

#[cfg(feature = "cacheable")]
fn is_normalized_relative_path(rel: &str) -> bool {
  if rel.is_empty() {
    return true;
  }
  if rel.starts_with('/') || rel.ends_with('/') || rel.contains('\\') || has_drive_prefix(rel) {
    return false;
  }
  !rel
    .split('/')
    .any(|segment| matches!(segment, "" | "." | ".."))
}

#[inline]
fn hash_rooted_bytes(bytes: &[u8]) -> u64 {
  let mut hasher = FxHasher::default();
  hasher.write(bytes);
  hasher.finish()
}

/// The interning kind for portable rooted paths.
///
/// Both `root_name` and `relative_path` (or leading `\0` + absolute path for
/// external paths) are stored inside `items` so `SliceInternable::eq` never
/// merges paths from different roots, while `Header` stores the precomputed
/// `FxHash` of `items`.
pub struct PreHashedRootedPath;

impl SliceInternable for PreHashedRootedPath {
  type Header = u64;
  type Item = u8;

  #[inline]
  fn hash(header: &u64, _items: &[u8]) -> u64 {
    *header
  }

  #[inline]
  fn eq(a: &[u8], b: &[u8]) -> bool {
    a == b
  }

  fn storage() -> &'static InternSliceStorage<Self> {
    static STORAGE: InternSliceStorage<PreHashedRootedPath> = InternSliceStorage::new();
    &STORAGE
  }
}

/// An interned, root-relative portable path (or normalized external path when
/// outside all configured roots).
///
/// Wire/in-memory byte layout inside the interned slice:
/// - Rooted: `<root_name>\0<posix_rel_path>` (`<root_name>\0` for the root itself)
/// - External: `\0<normalized_abs_path>`
#[cfg_attr(feature = "cacheable", cacheable(with=crate::cacheable::AsRootedPath))]
#[derive(Clone, PartialEq, Eq)]
pub struct RootedPath(pub(crate) InternedSlice<PreHashedRootedPath>);

impl RootedPath {
  /// Interns `path` after mapping it against `root_table`.
  pub fn new(path: &Path, root_table: &RootTable) -> Self {
    root_table.to_rooted(path)
  }

  /// Interns a path already known to be relative to `root_name`.
  ///
  /// # Panics
  ///
  /// Panics if `root_name` fails [`validate_root_name`] or `rel_path` is
  /// absolute, contains a NUL byte, or escapes the root via `..`.
  pub fn new_rooted(root_name: &str, rel_path: &str) -> Self {
    assert!(
      validate_root_name(root_name),
      "invalid root name `{root_name}` for RootedPath"
    );
    let normalized = normalize_relative_path(rel_path)
      .unwrap_or_else(|err| panic!("invalid relative path `{rel_path}` for RootedPath: {err}"));
    Self::intern_parts(Some(root_name), &normalized)
  }

  pub(crate) fn from_external_str(abs_path: &str) -> Self {
    assert!(
      !abs_path.as_bytes().contains(&b'\0'),
      "external path `{abs_path}` must not contain NUL byte"
    );
    Self::intern_parts(None, abs_path)
  }

  #[cfg(feature = "cacheable")]
  pub(crate) fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, &'static str> {
    let s = std::str::from_utf8(bytes).map_err(|_| "rooted path bytes must be valid UTF-8")?;
    let sep =
      memchr::memchr(b'\0', bytes).ok_or("rooted path bytes must contain a NUL delimiter")?;
    if memchr::memchr(b'\0', &bytes[sep + 1..]).is_some() {
      return Err("rooted path bytes must contain only one NUL delimiter");
    }

    if sep > 0 {
      let root_name = &s[..sep];
      if !validate_root_name(root_name) {
        return Err("rooted path contains invalid root name");
      }
      let rel = &s[sep + 1..];
      if !is_normalized_relative_path(rel) {
        return Err("rooted path contains non-normalized relative path");
      }
    }

    Ok(Self(InternedSlice::new(hash_rooted_bytes(bytes), bytes)))
  }

  fn intern_parts(root_name: Option<&str>, tail: &str) -> Self {
    let root_bytes = root_name.map_or(&[][..], str::as_bytes);
    let tail_bytes = tail.as_bytes();
    let total_len = root_bytes.len() + 1 + tail_bytes.len();
    if total_len <= STACK_BUF_SIZE {
      let mut buf = [0u8; STACK_BUF_SIZE];
      buf[..root_bytes.len()].copy_from_slice(root_bytes);
      buf[root_bytes.len()] = b'\0';
      buf[root_bytes.len() + 1..total_len].copy_from_slice(tail_bytes);
      let slice = &buf[..total_len];
      Self(InternedSlice::new(hash_rooted_bytes(slice), slice))
    } else {
      let mut buf = Vec::with_capacity(total_len);
      buf.extend_from_slice(root_bytes);
      buf.push(b'\0');
      buf.extend_from_slice(tail_bytes);
      Self(InternedSlice::new(hash_rooted_bytes(&buf), &buf))
    }
  }

  #[inline]
  fn split_parts(&self) -> (Option<&str>, &str) {
    let bytes = self.0.items();
    let sep = memchr::memchr(b'\0', bytes)
      .expect("RootedPath invariant: encoded bytes must contain NUL separator");
    let s =
      std::str::from_utf8(bytes).expect("RootedPath invariant: encoded bytes must be valid UTF-8");
    let tail = &s[sep + 1..];
    if sep == 0 {
      (None, tail)
    } else {
      (Some(&s[..sep]), tail)
    }
  }

  /// Returns `true` when this path is anchored to a named root.
  #[inline]
  pub fn is_rooted(&self) -> bool {
    self.0.items().first() != Some(&b'\0')
  }

  /// Returns `true` when this path fell outside all roots in `RootTable`.
  #[inline]
  pub fn is_external(&self) -> bool {
    !self.is_rooted()
  }

  /// Returns the root name if this path is rooted, or `None` if external.
  #[inline]
  pub fn root_name(&self) -> Option<&str> {
    self.split_parts().0
  }

  /// Returns the normalized POSIX relative path if rooted, or `None` if external.
  #[inline]
  pub fn relative_path(&self) -> Option<&str> {
    let (root, tail) = self.split_parts();
    root.map(|_| tail)
  }

  /// Returns the normalized absolute path if external, or `None` if rooted.
  #[inline]
  pub fn external_path(&self) -> Option<&str> {
    let (root, tail) = self.split_parts();
    root.is_none().then_some(tail)
  }

  /// Returns the canonical NUL-delimited UTF-8 byte encoding of this path.
  #[inline]
  pub fn as_encoded_bytes(&self) -> &[u8] {
    self.0.items()
  }

  /// The precomputed `FxHash` stored in the interned slice header.
  #[inline]
  pub fn precomputed_hash(&self) -> u64 {
    *self.0.header()
  }

  /// Resolves this portable path back to an OS [`InternedPath`] using `root_table`.
  #[inline]
  pub fn resolve(&self, root_table: &RootTable) -> InternedPath {
    root_table.from_rooted(self)
  }
}

impl Display for RootedPath {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self.split_parts() {
      (Some(root), "") => write!(f, "<{root}>"),
      (Some(root), rel) => write!(f, "<{root}>/{rel}"),
      (None, abs) => f.write_str(abs),
    }
  }
}

impl Debug for RootedPath {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "\"{self}\"")
  }
}

impl Hash for RootedPath {
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    state.write_u64(self.precomputed_hash());
  }
}

impl PartialOrd for RootedPath {
  #[inline]
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for RootedPath {
  #[inline]
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    self.0.items().cmp(other.0.items())
  }
}

pub type RootedPathMap<V> = HashMap<RootedPath, V, BuildHasherDefault<IdentityHasher>>;
pub type RootedPathSet = HashSet<RootedPath, BuildHasherDefault<IdentityHasher>>;
pub type RootedPathDashMap<V> = DashMap<RootedPath, V, BuildHasherDefault<IdentityHasher>>;
pub type RootedPathDashSet = DashSet<RootedPath, BuildHasherDefault<IdentityHasher>>;
pub type RootedPathIndexMap<V> = IndexMap<RootedPath, V, BuildHasherDefault<IdentityHasher>>;
pub type RootedPathIndexSet = IndexSet<RootedPath, BuildHasherDefault<IdentityHasher>>;
