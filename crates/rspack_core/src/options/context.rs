use std::{
  fmt,
  ops::Deref,
  path::{Path, PathBuf},
};

use rspack_cacheable::{cacheable, with::AsPreset};
use rspack_intern::Atom;
use rspack_loader_runner::ResourceData;
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path, Utf8PathBuf};

use crate::{contextify, parse_resource};

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ContextInner {
  Path(InternedPath),
  Raw(#[cacheable(with=AsPreset)] Atom),
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Context {
  inner: ContextInner,
}

impl Context {
  pub fn new(inner: Atom) -> Self {
    if Utf8Path::new(inner.as_str()).is_absolute() {
      Self {
        inner: ContextInner::Path(InternedPath::from(inner.as_str())),
      }
    } else {
      Self {
        inner: ContextInner::Raw(inner),
      }
    }
  }

  fn from_str(s: &str) -> Self {
    if Utf8Path::new(s).is_absolute() {
      Self {
        inner: ContextInner::Path(InternedPath::from(s)),
      }
    } else {
      Self {
        inner: ContextInner::Raw(Atom::from(s)),
      }
    }
  }

  pub fn as_str(&self) -> &str {
    match &self.inner {
      ContextInner::Path(path) => path.as_path().assert_utf8().as_str(),
      ContextInner::Raw(raw) => raw.as_str(),
    }
  }

  pub fn as_path(&self) -> &Utf8Path {
    Utf8Path::new(self.as_str())
  }
}

impl AsRef<Utf8Path> for Context {
  fn as_ref(&self) -> &Utf8Path {
    self.as_path()
  }
}

impl AsRef<Path> for Context {
  fn as_ref(&self) -> &Path {
    Path::new(self.as_str())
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
  fn from(v: String) -> Self {
    if Utf8Path::new(&v).is_absolute() {
      Self {
        inner: ContextInner::Path(InternedPath::from(v.as_str())),
      }
    } else {
      Self {
        inner: ContextInner::Raw(v.into()),
      }
    }
  }
}

impl From<&str> for Context {
  fn from(v: &str) -> Self {
    Self::from_str(v)
  }
}

impl From<Utf8PathBuf> for Context {
  fn from(v: Utf8PathBuf) -> Self {
    Self::from_str(v.as_str())
  }
}

impl From<&Utf8Path> for Context {
  fn from(v: &Utf8Path) -> Self {
    Self::from_str(v.as_str())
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
    write!(f, "{}", self.as_str())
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
  if let Some(path) = resource_data.path() {
    return dirname(path.as_str()).into();
  }
  let parsed = parse_resource(resource_data.resource());
  dirname(parsed.path.as_str()).into()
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
