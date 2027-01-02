use std::{borrow::Cow, path::MAIN_SEPARATOR};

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

  /// Normalizes path components and preserves a single trailing separator.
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
      && crate::is_clean_relative_path(suffix)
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
    let raw = self.as_str();
    match raw.strip_suffix(MAIN_SEPARATOR) {
      Some("") => Cow::Borrowed(self),
      // Keep drive roots intact and leave room to convert mixed separators in place.
      #[cfg(windows)]
      Some(s) if s.ends_with(':') || s.contains('/') => normalize_directory(self, self),
      Some(s) => normalize_directory(self, Utf8Path::new(s)),
      // Windows accepts / as a separator outside verbatim paths.
      #[cfg(windows)]
      None if raw.ends_with('/') && !raw.starts_with(r"\\?\") => normalize_directory(self, self),
      None => normalize_for_resolution(self),
    }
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

/// Normalizes a resolved path, stripping trailing separators except at the root.
#[inline]
pub fn normalize_for_resolution(path: &Utf8Path) -> Cow<'_, Utf8Path> {
  #[cfg(unix)]
  {
    let raw = path.as_str();
    if raw.is_empty() {
      return Cow::Borrowed(Utf8Path::new("."));
    }
    if raw == "/" {
      return Cow::Borrowed(path);
    }
    // Only empty components, "." and ".." require rewriting. Skip the root slash.
    let mut remaining = raw.strip_prefix('/').unwrap_or(raw).as_bytes();
    while let Some((&first, rest)) = remaining.split_first() {
      if first == b'/'
        || (first == b'.' && matches!(rest, b"" | [b'/', ..] | b"." | [b'.', b'/', ..]))
      {
        break;
      }
      let Some(slash) = memchr::memchr(b'/', rest) else {
        return Cow::Borrowed(path);
      };
      remaining = &rest[slash + 1..];
    }
    normalize_unix_from(raw, raw.len() - remaining.len())
  }
  #[cfg(windows)]
  {
    if is_clean_windows_path(path.as_str().as_bytes()) {
      return Cow::Borrowed(path);
    }
    normalize_windows(path)
  }
  #[cfg(not(any(unix, windows)))]
  {
    let std_path = path.as_std_path();
    match std_path.normalize() {
      // A clean path is already valid UTF-8. Other borrowed results (e.g. "." for
      // an empty path) still need to be converted.
      Cow::Borrowed(p) if std::ptr::eq(p, std_path) => Cow::Borrowed(path),
      Cow::Borrowed(p) => Cow::Borrowed(p.assert_utf8()),
      Cow::Owned(p) => Cow::Owned(p.assert_utf8()),
    }
  }
}

#[cfg(unix)]
fn normalize_unix_from(raw: &str, start: usize) -> Cow<'_, Utf8Path> {
  let root = usize::from(raw.starts_with('/'));
  let mut result = String::with_capacity(raw.len());
  // The prefix is already clean. Omit its last separator unless it is the root.
  result.push_str(&raw[..start.saturating_sub(1).max(root)]);
  let mut parent_boundary = root;
  for part in raw[start..].split('/') {
    match part {
      "" | "." => continue,
      ".." if result.len() > parent_boundary => {
        let end = memchr::memrchr(b'/', result.as_bytes()).unwrap_or(0);
        result.truncate(end.max(root));
        continue;
      }
      ".." if root != 0 => continue,
      _ => {}
    }
    if result.len() > root {
      result.push('/');
    }
    result.push_str(part);
    // Unresolved leading parents cannot be cancelled by later parents.
    if part == ".." {
      parent_boundary = result.len();
    }
  }
  if result.is_empty() {
    Cow::Borrowed(Utf8Path::new("."))
  } else {
    Cow::Owned(result.into())
  }
}

#[cfg(windows)]
#[inline]
fn is_clean_windows_path(bytes: &[u8]) -> bool {
  // Only native relative, rooted and drive-absolute paths can borrow the input.
  let mut rest = match bytes {
    [] | [b'\\', b'\\', ..] => return false,
    [drive, b':', tail @ ..] if drive.is_ascii_alphabetic() => {
      let Some(tail) = tail.strip_prefix(b"\\") else {
        return false;
      };
      tail
    }
    _ => bytes.strip_prefix(b"\\").unwrap_or(bytes),
  };
  // A trailing separator needs removing unless it belongs to the root.
  if rest.ends_with(b"\\") {
    return false;
  }
  loop {
    if matches!(
      rest,
      b"." | b".." | [b'.', b'\\', ..] | [b'.', b'.', b'\\', ..]
    ) {
      return false;
    }
    let Some(i) = memchr::memchr2(b'\\', b'/', rest) else {
      return true;
    };
    if i == 0 || rest[i] == b'/' {
      return false;
    }
    rest = &rest[i + 1..];
  }
}

#[cfg(windows)]
fn normalize_windows(path: &Utf8Path) -> Cow<'_, Utf8Path> {
  use camino::{Utf8Component, Utf8Prefix};

  let mut result = String::with_capacity(path.as_str().len());
  let mut root_end = 0;
  let mut rooted = false;
  let mut depth = 0;
  for component in path.components() {
    match component {
      Utf8Component::Prefix(prefix) => {
        // Convert ordinary UNC separators, but preserve verbatim and device prefixes.
        if let Utf8Prefix::UNC(server, share) = prefix.kind() {
          result.push_str(r"\\");
          result.push_str(server);
          result.push('\\');
          result.push_str(share);
        } else {
          result.push_str(prefix.as_str());
        }
        root_end = result.len();
      }
      Utf8Component::RootDir => {
        result.push('\\');
        rooted = true;
        root_end = result.len();
      }
      Utf8Component::CurDir => {}
      Utf8Component::ParentDir if depth > 0 => {
        let end = memchr::memrchr(b'\\', &result.as_bytes()[root_end..]).unwrap_or(0);
        result.truncate(root_end + end);
        depth -= 1;
      }
      Utf8Component::ParentDir if rooted => {}
      Utf8Component::ParentDir | Utf8Component::Normal(_) => {
        if result.len() > root_end {
          result.push('\\');
        }
        result.push_str(component.as_str());
        // Unresolved parents must survive subsequent ".." components.
        if matches!(component, Utf8Component::Normal(_)) {
          depth += 1;
        }
      }
    }
  }
  if result.is_empty() {
    return Cow::Borrowed(Utf8Path::new("."));
  }
  // A bare drive stays drive-relative ("C:."), while a namespace prefix gets a root.
  if !rooted && result.len() == root_end {
    result.push(if result.starts_with(r"\\") { '\\' } else { '.' });
  }
  Cow::Owned(result.into())
}

// Exclude the final native separator when possible so clean directories can borrow the input.
fn normalize_directory<'a>(path: &'a Utf8Path, prefix: &'a Utf8Path) -> Cow<'a, Utf8Path> {
  let normalized = normalize_for_resolution(prefix);
  if normalized.as_str().ends_with(MAIN_SEPARATOR) {
    return normalized;
  }
  if normalized.as_str() == prefix.as_str() {
    return Cow::Borrowed(path);
  }
  if normalized.as_str() == "." {
    return Cow::Borrowed(Utf8Path::new(if cfg!(windows) { ".\\" } else { "./" }));
  }
  let mut result = normalized.into_owned().into_string();
  result.push(MAIN_SEPARATOR);
  Cow::Owned(result.into())
}
