use std::{
  fmt,
  hash::{Hash, Hasher},
  ops::Deref,
  path::{Path, PathBuf},
};

use rspack_cacheable::{cacheable, with::AsPreset};
use rspack_intern::Atom;
use rspack_loader_runner::{ResourceData, get_scheme};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path, Utf8PathBuf};

use crate::{contextify, parse_resource};

#[cacheable]
#[derive(Debug, Clone)]
pub struct Context(ContextKind);

#[cacheable]
#[derive(Debug, Clone)]
enum ContextKind {
  Directory(InternedPath),
  Scheme(#[cacheable(with=AsPreset)] Atom),
}

impl Context {
  pub fn new(inner: Atom) -> Self {
    Self::from(inner.as_str())
  }

  pub fn as_str(&self) -> &str {
    match &self.0 {
      ContextKind::Directory(path) => path.as_path().assert_utf8().as_str(),
      ContextKind::Scheme(context) => context.as_str(),
    }
  }

  pub fn as_path(&self) -> &Utf8Path {
    Utf8Path::new(self.as_str())
  }
}

impl PartialEq for Context {
  fn eq(&self, other: &Self) -> bool {
    self.as_str() == other.as_str()
  }
}

impl Eq for Context {}

impl Hash for Context {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.as_str().hash(state);
  }
}

impl AsRef<Utf8Path> for Context {
  fn as_ref(&self) -> &Utf8Path {
    self.as_path()
  }
}

impl AsRef<Path> for Context {
  fn as_ref(&self) -> &Path {
    match &self.0 {
      ContextKind::Directory(path) => path.as_path(),
      ContextKind::Scheme(context) => Path::new(context.as_str()),
    }
  }
}

impl AsRef<str> for Context {
  fn as_ref(&self) -> &str {
    self.as_str()
  }
}

impl Deref for Context {
  type Target = str;

  fn deref(&self) -> &Self::Target {
    self.as_str()
  }
}

impl From<String> for Context {
  fn from(value: String) -> Self {
    Self::from(value.as_str())
  }
}

impl From<&str> for Context {
  fn from(value: &str) -> Self {
    if get_scheme(value).is_none() {
      Self::from(Utf8Path::new(value))
    } else {
      Self(ContextKind::Scheme(value.into()))
    }
  }
}

impl From<Utf8PathBuf> for Context {
  fn from(value: Utf8PathBuf) -> Self {
    Self::from(value.as_path())
  }
}

impl From<&Utf8Path> for Context {
  fn from(value: &Utf8Path) -> Self {
    Self(ContextKind::Directory(value.into()))
  }
}

impl From<InternedPath> for Context {
  fn from(value: InternedPath) -> Self {
    Self(ContextKind::Directory(value))
  }
}

impl From<PathBuf> for Context {
  fn from(value: PathBuf) -> Self {
    value.assert_utf8().into()
  }
}

impl From<&Path> for Context {
  fn from(value: &Path) -> Self {
    value.assert_utf8().into()
  }
}

impl fmt::Display for Context {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

impl Context {
  pub fn shorten(&self, request: &str) -> String {
    contextify(self.as_str(), request)
  }
}

fn dirname(path: &str) -> &str {
  let Some((index, separator)) = path.rmatch_indices(['/', '\\']).next() else {
    return path;
  };
  if path[..index].contains(separator) {
    &path[..index]
  } else {
    &path[..index + 1]
  }
}

pub fn get_context(resource_data: &ResourceData) -> Context {
  if let Some(context) = resource_data.context() {
    return context.into();
  }

  let parsed;
  let path = if let Some(path) = resource_data.path() {
    path.as_str()
  } else {
    parsed = parse_resource(resource_data.resource());
    parsed.path.as_str()
  };
  let directory = dirname(path);
  if get_scheme(path).is_none() {
    Utf8Path::new(directory).into()
  } else {
    Context(ContextKind::Scheme(directory.into()))
  }
}

#[test]
fn dirname_data_uri() {
  let d = dirname("data:text/javascript,import \"a\"");
  assert_eq!(d, "data:text/");
}

#[test]
fn dirname_non_ascii_path() {
  let d = dirname("C:/非常长的中文来测试宽字符溢出问题/src/index.js");
  assert_eq!(d, "C:/非常长的中文来测试宽字符溢出问题/src");
}

#[test]
fn context_prefers_explicit_resource_context() {
  let mut resource_data = ResourceData::from("http://test.rspack.rs/original/entry.js".to_owned());
  resource_data.set_context(Some("http://test.rspack.rs/redirected".into()));

  assert_eq!(
    get_context(&resource_data).as_str(),
    "http://test.rspack.rs/redirected"
  );
}
