use super::{JSONMap, JSONValue};

/// A borrowed target from a package's `imports` or `exports` field.
#[derive(Clone, Copy)]
pub(crate) struct ImportsExportsEntry<'a>(&'a JSONValue<'a>);

impl<'a> ImportsExportsEntry<'a> {
  pub(crate) fn new(value: &'a JSONValue<'a>) -> Self {
    Self(value)
  }

  pub(crate) fn kind(self) -> ImportsExportsKind<'a> {
    match self.0 {
      JSONValue::String(value) => ImportsExportsKind::String(value),
      JSONValue::Array(values) => ImportsExportsKind::Array(ImportsExportsArray(values)),
      JSONValue::Object(map) => ImportsExportsKind::Map(ImportsExportsMap(map)),
      JSONValue::Static(_) => ImportsExportsKind::Invalid,
    }
  }

  pub(crate) fn as_map(self) -> Option<ImportsExportsMap<'a>> {
    match self.0 {
      JSONValue::Object(map) => Some(ImportsExportsMap(map)),
      _ => None,
    }
  }
}

pub(crate) enum ImportsExportsKind<'a> {
  String(&'a str),
  Array(ImportsExportsArray<'a>),
  Map(ImportsExportsMap<'a>),
  Invalid,
}

pub(crate) struct ImportsExportsArray<'a>(&'a [JSONValue<'a>]);

impl<'a> ImportsExportsArray<'a> {
  pub(crate) fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub(crate) fn len(&self) -> usize {
    self.0.len()
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = ImportsExportsEntry<'a>> {
    self.0.iter().map(ImportsExportsEntry)
  }
}

pub(crate) struct ImportsExportsMap<'a>(&'a JSONMap<'a>);

impl<'a> ImportsExportsMap<'a> {
  #[inline]
  pub(crate) fn get(&self, key: &str) -> Option<ImportsExportsEntry<'a>> {
    self.0.get(key).map(ImportsExportsEntry)
  }

  fn keys(&self) -> impl Iterator<Item = &'a str> {
    self.0.keys().map(|key| key.as_ref())
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = (&'a str, ImportsExportsEntry<'a>)> {
    self
      .0
      .iter()
      .map(|(key, value)| (key.as_ref(), ImportsExportsEntry(value)))
  }
}

/// Classifies only the top-level object. Targets and conditions are evaluated per request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportsShape {
  Main,
  Subpaths,
  MixedKeys,
}

impl ExportsShape {
  pub(crate) fn of(exports: ImportsExportsEntry<'_>) -> Self {
    let Some(map) = exports.as_map() else {
      return Self::Main;
    };
    let mut has_prefixed_key = false;
    let mut has_unprefixed_key = false;
    let mut has_subpath = false;
    for key in map.keys() {
      match key.as_bytes() {
        [b'.'] | [b'.', b'/', ..] | [b'#', ..] => {
          has_prefixed_key = true;
          has_subpath = true;
        }
        // Preserve the historical root fallback for keys such as ".legacy".
        [b'.', ..] => has_prefixed_key = true,
        _ => has_unprefixed_key = true,
      }
      if has_prefixed_key && has_unprefixed_key {
        return Self::MixedKeys;
      }
    }
    if has_subpath {
      Self::Subpaths
    } else {
      Self::Main
    }
  }
}
