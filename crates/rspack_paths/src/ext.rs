use std::borrow::Cow;

use camino::{Utf8Path, Utf8PathBuf};
use sugar_path::SugarPath;

use crate::AssertUtf8;

/// UTF-8 path convenience operations backed by `sugar_path` at the boundary.
pub trait Utf8PathExt {
  fn relative<P: AsRef<Utf8Path>>(&self, base: P) -> Utf8PathBuf;

  fn absolutize(&self) -> Cow<'_, Utf8Path>;

  fn absolutize_with<P: AsRef<Utf8Path>>(&self, base: P) -> Cow<'_, Utf8Path>;

  fn normalize(&self) -> Cow<'_, Utf8Path>;

  fn to_slash(&self) -> Cow<'_, str>;
}

impl Utf8PathExt for Utf8Path {
  #[inline]
  fn relative<P: AsRef<Utf8Path>>(&self, base: P) -> Utf8PathBuf {
    self
      .as_std_path()
      .relative(base.as_ref().as_std_path())
      .assert_utf8()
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
    match self
      .as_std_path()
      .absolutize_with(base.as_ref().as_std_path())
    {
      Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
      Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
    }
  }

  #[inline]
  fn normalize(&self) -> Cow<'_, Utf8Path> {
    match self.as_std_path().normalize() {
      Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
      Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
    }
  }

  #[inline]
  fn to_slash(&self) -> Cow<'_, str> {
    self
      .as_std_path()
      .to_slash()
      .expect("Utf8Path is guaranteed to be valid UTF-8")
  }
}
