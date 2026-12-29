use std::borrow::Cow;

use camino::{Utf8Path, Utf8PathBuf};
use sugar_path::SugarPath;

use crate::AssertUtf8;

/// Convenience operations for UTF-8 paths.
pub trait Utf8PathExt {
  /// Like [`Utf8Path::join`], but reserves space for the child name and separator up front.
  fn join_child(&self, name: &str) -> Utf8PathBuf;

  fn relative<P: AsRef<Utf8Path>>(&self, base: P) -> Utf8PathBuf;

  /// Like [`Self::relative`], borrowing a descendant path when possible.
  fn relative_cow<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path> {
    Cow::Owned(self.relative(base))
  }

  fn absolutize(&self) -> Cow<'_, Utf8Path>;

  fn absolutize_with<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path>;

  fn normalize(&self) -> Cow<'_, Utf8Path>;

  fn to_slash(&self) -> Cow<'_, str>;
}

impl Utf8PathExt for Utf8Path {
  #[inline]
  fn join_child(&self, name: &str) -> Utf8PathBuf {
    let mut path = Utf8PathBuf::with_capacity(self.as_str().len() + 1 + name.len());
    path.push(self);
    path.push(name);
    path
  }

  #[inline]
  fn relative<P: AsRef<Utf8Path>>(&self, base: P) -> Utf8PathBuf {
    self
      .as_std_path()
      .relative(base.as_ref().as_std_path())
      .assert_utf8()
  }

  #[cfg(unix)]
  #[inline]
  fn relative_cow<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path> {
    let base = base.as_ref();
    // Only borrow a complete, clean suffix. Leave normalization and other roots to relative().
    if base.is_absolute()
      && let Some(suffix) = self.as_str().strip_prefix(base.as_str())
      && let Some(suffix) = suffix.strip_prefix('/')
      && suffix
        .as_bytes()
        .split(|&b| b == b'/')
        .all(|part| !matches!(part, b"" | b"." | b".."))
    {
      return Cow::Borrowed(Utf8Path::new(suffix));
    }
    Cow::Owned(self.relative(base))
  }

  #[cfg(windows)]
  #[inline]
  fn relative_cow<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path> {
    let base = base.as_ref();
    // Only handle ordinary drive paths with an exact base prefix. Keep UNC,
    // device paths, case folding and normalization in relative().
    if let Some(suffix) = self.as_str().strip_prefix(base.as_str())
      && let Some(suffix) = suffix.strip_prefix(['/', '\\'])
      && base.as_str().as_bytes().get(1) == Some(&b':')
      && base.is_absolute()
      && suffix
        .as_bytes()
        .split(|&b| b == b'/' || b == b'\\')
        .all(|part| !matches!(part, b"" | b"." | b".."))
    {
      // relative() always emits native separators on Windows.
      if suffix.contains('/') {
        #[expect(
          clippy::disallowed_methods,
          reason = "The separator is present, so use str::replace's single-byte ASCII fast path."
        )]
        return Cow::Owned(Utf8PathBuf::from(suffix.replace('/', "\\")));
      }
      return Cow::Borrowed(Utf8Path::new(suffix));
    }
    Cow::Owned(self.relative(base))
  }

  #[inline]
  fn absolutize(&self) -> Cow<'_, Utf8Path> {
    match self.as_std_path().absolutize() {
      Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
      Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
    }
  }

  #[inline]
  fn absolutize_with<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path> {
    if self.is_absolute() {
      return normalize_for_resolution(self);
    }
    let base = base.as_ref();
    #[cfg(unix)]
    if base.is_absolute() {
      let joined = base.join_child(self.as_str());
      // Keep the preallocated buffer when normalization returns the original path.
      return Cow::Owned(match normalize_for_resolution(&joined) {
        Cow::Borrowed(path) if std::ptr::eq(path, joined.as_path()) => joined,
        normalized => normalized.into_owned(),
      });
    }
    match self.as_std_path().absolutize_with(base.as_std_path()) {
      Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
      Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
    }
  }

  #[inline]
  fn normalize(&self) -> Cow<'_, Utf8Path> {
    normalize_for_resolution(self)
  }

  #[inline]
  fn to_slash(&self) -> Cow<'_, str> {
    let path = self.as_str();
    if std::path::MAIN_SEPARATOR == '/' || !path.contains(std::path::MAIN_SEPARATOR) {
      return Cow::Borrowed(path);
    }
    #[expect(
      clippy::disallowed_methods,
      reason = "The separator is present, so use str::replace's single-byte ASCII fast path."
    )]
    Cow::Owned(path.replace(std::path::MAIN_SEPARATOR, "/"))
  }
}

// Resolution strips trailing separators except at the root, even when joining an empty child.
#[inline]
fn normalize_for_resolution(path: &Utf8Path) -> Cow<'_, Utf8Path> {
  let std_path = path.as_std_path();
  match std_path.normalize() {
    // A clean path is already valid UTF-8. Other borrowed results (e.g. "." for
    // an empty path) still need to be converted.
    Cow::Borrowed(p) if std::ptr::eq(p, std_path) => Cow::Borrowed(path),
    Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
    Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
  }
}
