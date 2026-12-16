use super::{JSONMap, JSONValue};

/// A borrowed target from a package's `imports` or `exports` field.
#[derive(Clone, Copy)]
pub(crate) struct ImportsExportsEntry<'a> {
  value: &'a JSONValue<'a>,
  cached_keys: Option<ExportsKeys>,
}

impl<'a> ImportsExportsEntry<'a> {
  pub(crate) fn new(value: &'a JSONValue<'a>) -> Self {
    Self {
      value,
      cached_keys: None,
    }
  }

  pub(crate) fn with_cached_keys(self, keys: ExportsKeys) -> Self {
    Self {
      cached_keys: Some(keys),
      ..self
    }
  }

  pub(crate) fn kind(self) -> ImportsExportsKind<'a> {
    match self.value {
      JSONValue::String(value) => ImportsExportsKind::String(value),
      JSONValue::Array(values) => ImportsExportsKind::Array(ImportsExportsArray(values)),
      JSONValue::Object(map) => ImportsExportsKind::Map(ImportsExportsMap(map)),
      JSONValue::Static(_) => ImportsExportsKind::Invalid,
    }
  }

  pub(crate) fn as_map(self) -> Option<ImportsExportsMap<'a>> {
    match self.value {
      JSONValue::Object(map) => Some(ImportsExportsMap(map)),
      _ => None,
    }
  }

  #[inline]
  pub(crate) fn keys(&self) -> ExportsKeys {
    self.cached_keys.unwrap_or_else(|| self.classify_keys())
  }

  fn classify_keys(&self) -> ExportsKeys {
    let Some(map) = self.as_map() else {
      return ExportsKeys::Conditions;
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
        return ExportsKeys::Mixed;
      }
    }
    if has_subpath {
      ExportsKeys::Subpaths
    } else {
      ExportsKeys::Conditions
    }
  }
}

/// The top-level keys of an `exports` entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExportsKeys {
  /// A non-object value or a map treated as main-entry conditions.
  Conditions,
  /// A subpath map with keys such as `"."` and `"./foo"`.
  Subpaths,
  /// An invalid combination of prefixed and unprefixed keys.
  Mixed,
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
    self.0.iter().map(ImportsExportsEntry::new)
  }
}

pub(crate) struct ImportsExportsMap<'a>(&'a JSONMap<'a>);

impl<'a> ImportsExportsMap<'a> {
  #[inline]
  pub(crate) fn get(&self, key: &str) -> Option<ImportsExportsEntry<'a>> {
    self.0.get(key).map(ImportsExportsEntry::new)
  }

  fn keys(&self) -> impl Iterator<Item = &'a str> {
    self.0.keys().map(|key| key.as_ref())
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = (&'a str, ImportsExportsEntry<'a>)> {
    self
      .0
      .iter()
      .map(|(key, value)| (key.as_ref(), ImportsExportsEntry::new(value)))
  }
}
