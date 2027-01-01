#[cfg(windows)]
use std::borrow::Cow;
pub use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR, is_separator};
use std::{
  collections::{HashMap, HashSet},
  ffi::{OsStr, OsString},
  fmt::{self, Debug, Display},
  hash::{BuildHasherDefault, Hash, Hasher},
  ops::Deref,
};

pub use camino::{
  Utf8Component, Utf8Components, Utf8Path, Utf8PathBuf, Utf8Prefix, Utf8PrefixComponent,
};
use dashmap::{DashMap, DashSet};
use indexmap::{IndexMap, IndexSet};
#[cfg(feature = "cacheable")]
use rspack_cacheable::cacheable;
use rspack_intern::{InternSliceStorage, InternedSlice, SliceInternable};
use rustc_hash::FxHasher;
pub use ustr::IdentityHasher;

#[cfg(feature = "cacheable")]
mod cacheable;
mod ext;
mod path_list;
pub use ext::{Utf8PathExt, normalize_for_resolution};
pub use path_list::InternedPathList;

/// Returns true if every slash-separated component is nonempty and neither `.` nor `..`.
#[cfg(unix)]
#[inline]
pub fn is_clean_relative_path(path: &str) -> bool {
  path
    .as_bytes()
    .split(|&b| b == b'/')
    .all(|part| !matches!(part, b"" | b"." | b".."))
}

/// Returns the same parent as [`Utf8Path::parent`], preserving its exact spelling.
#[inline]
pub fn parent_path(path: &Utf8Path) -> Option<&Utf8Path> {
  #[cfg(unix)]
  {
    // Skip trailing separators and `.` components on both the path and its parent.
    let path = trim_trailing_components(path.as_str());
    if matches!(path, "" | "/") {
      return None;
    }
    let parent = match memchr::memrchr(b'/', path.as_bytes()) {
      None => "",
      Some(0) => "/",
      Some(i) => trim_trailing_components(&path[..i]),
    };
    Some(Utf8Path::new(parent))
  }
  #[cfg(not(unix))]
  path.parent()
}

#[cfg(unix)]
#[inline]
fn trim_trailing_components(mut path: &str) -> &str {
  // Preserve the root, a leading `.` and all `..` components.
  while let Some(rest) = path.strip_suffix('/').or_else(|| path.strip_suffix("/.")) {
    if rest.is_empty() {
      return "/";
    }
    path = rest;
  }
  path
}

/// Returns the byte index immediately after a DOS device path prefix
/// (`\\\\?\\` or `\\\\.\\`), or zero when `path` has no such prefix.
///
/// The prefix is ASCII, so the byte index is also a valid UTF-8 slice boundary.
#[cfg(windows)]
#[inline]
pub fn dos_device_path_prefix_len(path: &str) -> usize {
  let bytes = path.as_bytes();
  if bytes.len() >= 4
    && bytes[0] == b'\\'
    && bytes[1] == b'\\'
    && matches!(bytes[2], b'?' | b'.')
    && bytes[3] == b'\\'
  {
    4
  } else {
    0
  }
}

/// Converts a DOS device drive or UNC path to its legacy Win32 spelling.
/// Other DOS device namespaces are returned unchanged.
#[cfg(windows)]
#[inline]
pub fn strip_dos_device_path_prefix(path: &str) -> Cow<'_, str> {
  let prefix_len = dos_device_path_prefix_len(path);
  if prefix_len == 0 {
    return Cow::Borrowed(path);
  }

  let path_without_prefix = &path[prefix_len..];
  let bytes = path_without_prefix.as_bytes();
  if bytes.len() >= 3
    && bytes[0].is_ascii_alphabetic()
    && bytes[1] == b':'
    && matches!(bytes[2], b'/' | b'\\')
  {
    return Cow::Borrowed(path_without_prefix);
  }

  if bytes
    .get(..4)
    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"UNC\\"))
  {
    let mut legacy_path = String::with_capacity(path_without_prefix.len() - 2);
    legacy_path.push_str(r"\\");
    legacy_path.push_str(&path_without_prefix[4..]);
    return Cow::Owned(legacy_path);
  }

  Cow::Borrowed(path)
}

pub trait AssertUtf8 {
  type Output;
  fn assert_utf8(self) -> Self::Output;
}

#[allow(clippy::disallowed_types)]
impl AssertUtf8 for std::path::PathBuf {
  type Output = Utf8PathBuf;

  /// Assert `self` is a valid UTF-8 `PathBuf` and convert to [`Utf8PathBuf`].
  ///
  /// # Panics
  ///
  /// Panics if `self` is not a valid UTF-8 path.
  fn assert_utf8(self) -> Self::Output {
    Utf8PathBuf::from_path_buf(self).unwrap_or_else(|p| {
      panic!("expected UTF-8 path, got: {}", p.display());
    })
  }
}

#[allow(clippy::disallowed_types)]
impl<'a> AssertUtf8 for &'a std::path::Path {
  type Output = &'a Utf8Path;

  /// Assert `self` is a valid UTF-8 `Path` and convert to [`Utf8Path`].
  ///
  /// # Panics
  ///
  /// Panics if `self` is not a valid UTF-8 path.
  fn assert_utf8(self) -> Self::Output {
    Utf8Path::from_path(self).unwrap_or_else(|| {
      panic!("expected UTF-8 path, got: {}", self.display());
    })
  }
}

impl AssertUtf8 for OsString {
  type Output = String;

  /// Assert `self` is a valid UTF-8 [`OsString`] and convert to [`String`].
  ///
  /// # Panics
  ///
  /// Panics if `self` is not valid UTF-8.
  fn assert_utf8(self) -> Self::Output {
    self.into_string().unwrap_or_else(|s| {
      panic!("expected UTF-8 path, got: {}", s.to_string_lossy());
    })
  }
}

impl<'a> AssertUtf8 for &'a OsStr {
  type Output = &'a str;

  /// Assert `self` is a valid UTF-8 [`OsStr`] and convert to `&str`.
  ///
  /// # Panics
  ///
  /// Panics if `self` is not valid UTF-8.
  fn assert_utf8(self) -> Self::Output {
    self.to_str().unwrap_or_else(|| {
      panic!("expected UTF-8 path, got: {}", self.to_string_lossy());
    })
  }
}

/// The interning kind for paths: a header holding the precomputed [`hash_path`] of the path,
/// plus the path's UTF-8 bytes, stored together in one allocation.
///
/// Kept private so that every entry in [`PreHashedPath::storage`] is guaranteed to be valid UTF-8
/// inserted exclusively through [`InternedPath`].
///
/// This is what makes an [`InternedPath`] a thin pointer with a content hash attached and no second
/// indirection to reach the bytes.
struct PreHashedPath;

impl SliceInternable for PreHashedPath {
  type Header = u64;
  type Item = u8;

  /// The header already is the path's hash, so interning never rehashes a path.
  #[inline]
  fn hash(header: &u64, _bytes: &[u8]) -> u64 {
    *header
  }

  /// Mirrors [`hash_path`]'s per-platform scheme, so that two paths which hash the same are
  /// deduplicated exactly when they compare equal: raw UTF-8 bytes on Unix (matching the
  /// bulk-byte hash), component-normalized [`Utf8Path::eq`] elsewhere (matching `Utf8Path::hash`).
  fn eq(a: &[u8], b: &[u8]) -> bool {
    #[cfg(unix)]
    {
      a == b
    }
    #[cfg(not(unix))]
    {
      // Identical bytes are identical paths, and that is what nearly every probe sees. Only
      // spellings that differ but normalize to the same components pay for `Utf8Path::components`.
      a == b || path_from_bytes(a) == path_from_bytes(b)
    }
  }

  fn storage() -> &'static InternSliceStorage<Self> {
    static STORAGE: InternSliceStorage<PreHashedPath> = InternSliceStorage::new();
    &STORAGE
  }
}

/// Reads back UTF-8 bytes stored inside [`PreHashedPath`].
#[inline]
fn path_from_bytes(bytes: &[u8]) -> &Utf8Path {
  // SAFETY: `PreHashedPath` is private and only constructed from valid UTF-8 bytes.
  Utf8Path::new(unsafe { std::str::from_utf8_unchecked(bytes) })
}

/// An interned UTF-8 path: equal paths share one allocation process-wide, so equality is a pointer
/// comparison and each path is stored once as a compact UTF-8 byte slice. Hashing still uses the
/// precomputed content hash (see [`Hash`] below).
#[cfg_attr(feature = "cacheable", cacheable(with=cacheable::AsInternedPath))]
#[derive(Clone, PartialEq, Eq)]
pub struct InternedPath(InternedSlice<PreHashedPath>);

impl Debug for InternedPath {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    Debug::fmt(self.as_path(), f)
  }
}

impl Display for InternedPath {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_path().as_str())
  }
}

impl InternedPath {
  #[inline]
  pub fn new(path: &Utf8Path) -> Self {
    Self::from_bytes(path.as_str().as_bytes())
  }

  /// Intern valid UTF-8 path bytes.
  #[inline]
  pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
    debug_assert!(std::str::from_utf8(bytes).is_ok());
    Self(InternedSlice::new(hash_path_bytes(bytes), bytes))
  }

  /// Build an `InternedPath` from a precomputed hash without rehashing. The caller MUST guarantee
  /// that `hash` equals [`hash_path`] of `path`. Used at boundaries (e.g. consuming
  /// `rspack_resolver`) where the same `FxHash` has already been computed upstream.
  #[inline]
  pub fn from_parts(hash: u64, path: &Utf8Path) -> Self {
    Self(InternedSlice::new(hash, path.as_str().as_bytes()))
  }

  #[inline]
  pub fn as_path(&self) -> &Utf8Path {
    path_from_bytes(self.0.items())
  }

  /// The `FxHash` of the path bytes, computed once when the path was first interned.
  #[inline]
  pub fn precomputed_hash(&self) -> u64 {
    *self.0.header()
  }
}

/// Hash a UTF-8 path with `FxHasher`, hashing the raw UTF-8 bytes on Unix rather than walking
/// components as `Utf8Path::hash` does — materially cheaper on the resolver's hot path.
///
/// `rspack_resolver` computes this once per cached path, which lets [`InternedPath::from_parts`]
/// intern a resolved dependency without rehashing it.
#[inline]
pub fn hash_path(path: &Utf8Path) -> u64 {
  hash_path_bytes(path.as_str().as_bytes())
}

#[inline]
fn hash_path_bytes(bytes: &[u8]) -> u64 {
  let mut hasher = FxHasher::default();
  #[cfg(unix)]
  hasher.write(bytes);
  #[cfg(not(unix))]
  path_from_bytes(bytes).hash(&mut hasher);
  hasher.finish()
}

impl Deref for InternedPath {
  type Target = Utf8Path;

  #[inline]
  fn deref(&self) -> &Self::Target {
    self.as_path()
  }
}

impl AsRef<Utf8Path> for InternedPath {
  #[inline]
  fn as_ref(&self) -> &Utf8Path {
    self.as_path()
  }
}

#[allow(clippy::disallowed_types)]
impl AsRef<std::path::Path> for InternedPath {
  #[inline]
  fn as_ref(&self) -> &std::path::Path {
    self.as_path().as_std_path()
  }
}

impl AsRef<str> for InternedPath {
  #[inline]
  fn as_ref(&self) -> &str {
    self.as_path().as_str()
  }
}

impl From<Utf8PathBuf> for InternedPath {
  #[inline]
  fn from(value: Utf8PathBuf) -> Self {
    Self::new(&value)
  }
}

impl From<&Utf8PathBuf> for InternedPath {
  #[inline]
  fn from(value: &Utf8PathBuf) -> Self {
    Self::new(value)
  }
}

impl From<&Utf8Path> for InternedPath {
  #[inline]
  fn from(value: &Utf8Path) -> Self {
    Self::new(value)
  }
}

impl From<&InternedPath> for InternedPath {
  #[inline]
  fn from(value: &InternedPath) -> Self {
    value.clone()
  }
}

impl From<&str> for InternedPath {
  #[inline]
  fn from(value: &str) -> Self {
    Self::new(Utf8Path::new(value))
  }
}

impl From<String> for InternedPath {
  #[inline]
  fn from(value: String) -> Self {
    Self::new(Utf8Path::new(&value))
  }
}

impl From<&String> for InternedPath {
  #[inline]
  fn from(value: &String) -> Self {
    Self::new(Utf8Path::new(value.as_str()))
  }
}

impl Hash for InternedPath {
  /// Hashes by content, not by the interned pointer: [`InternedPathMap`] and friends feed this
  /// straight into [`IdentityHasher`], and pointer addresses are allocation-aligned (low bits
  /// always zero, so hashbrown would cluster every entry into a few buckets) and differ between
  /// runs, which would make anything ordered by hash non-deterministic.
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    state.write_u64(self.precomputed_hash());
  }
}

/// A standard `HashMap` using `InternedPath` as the key type with a custom `Hasher`
/// that just uses the precomputed hash for speed instead of calculating it.
pub type InternedPathMap<V> = HashMap<InternedPath, V, BuildHasherDefault<IdentityHasher>>;

/// A standard `HashSet` using `InternedPath` as the key type with a custom `Hasher`
/// that just uses the precomputed hash for speed instead of calculating it.
pub type InternedPathSet = HashSet<InternedPath, BuildHasherDefault<IdentityHasher>>;

/// A standard `DashMap` using `InternedPath` as the key type with a custom `Hasher`
/// that just uses the precomputed hash for speed instead of calculating it.
pub type InternedPathDashMap<V> = DashMap<InternedPath, V, BuildHasherDefault<IdentityHasher>>;

/// A standard `DashSet` using `InternedPath` as the key type with a custom `Hasher`
/// that just uses the precomputed hash for speed instead of calculating it.
pub type InternedPathDashSet = DashSet<InternedPath, BuildHasherDefault<IdentityHasher>>;

/// An indexed map using the path's precomputed hash.
pub type InternedPathIndexMap<V> = IndexMap<InternedPath, V, BuildHasherDefault<IdentityHasher>>;

/// A standard `IndexSet` using `InternedPath` as the key type with a custom `Hasher`
/// that just uses the precomputed hash for speed instead of calculating it.
pub type InternedPathIndexSet = IndexSet<InternedPath, BuildHasherDefault<IdentityHasher>>;
