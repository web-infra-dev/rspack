use std::borrow::Cow;

use rspack_cacheable::{
  cacheable,
  with::{AsMap, AsPreset},
};
use rspack_intern::{Atom, AtomRef, IndexAtomMap};
use serde::{Serialize, de::DeserializeOwned};

/// Hybrid extra property value shared between Rust and JS:
/// - `Json`: compact JSON text stored without constructing a Rust JSON DOM.
/// - `Buffer`: binary fallback serialized on the JS side (e.g. `v8.serialize`
///   for `Set`, `Map`, `Date`, `RegExp`, `BigInt`, typed arrays, or circular references).
#[cacheable]
#[derive(Debug, PartialEq, Eq)]
pub enum ExtraValue {
  Json(Box<str>),
  Buffer(Box<[u8]>),
}

impl Default for ExtraValue {
  fn default() -> Self {
    Self::Json("null".into())
  }
}

impl ExtraValue {
  pub fn from_json(json: impl Into<Box<str>>) -> Self {
    Self::Json(json.into())
  }

  pub fn from_buffer(buffer: impl Into<Box<[u8]>>) -> Self {
    Self::Buffer(buffer.into())
  }

  /// Serializes any [`Serialize`] value into compact JSON text.
  pub fn from_serialize<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Self> {
    serde_json::to_string(value).map(|json| Self::Json(json.into_boxed_str()))
  }

  /// Creates an `ExtraValue` from a finite `f64`. Returns `None` for `NaN` or
  /// infinities because JSON does not represent non-finite numbers.
  pub fn from_f64(value: f64) -> Option<Self> {
    value
      .is_finite()
      .then(|| Self::from_serialize(&value).expect("finite f64 should serialize to compact JSON"))
  }

  #[inline]
  pub fn as_json(&self) -> Option<&str> {
    match self {
      Self::Json(json) => Some(json),
      Self::Buffer(_) => None,
    }
  }

  #[inline]
  pub fn as_buffer(&self) -> Option<&[u8]> {
    match self {
      Self::Buffer(bytes) => Some(bytes),
      Self::Json(_) => None,
    }
  }

  /// Appends compact JSON bytes for `Json` values into `out`.
  /// Returns `false` for `Buffer` values.
  #[inline]
  pub fn write_json(&self, out: &mut Vec<u8>) -> bool {
    match self {
      Self::Json(json) => {
        out.extend_from_slice(json.as_bytes());
        true
      }
      Self::Buffer(_) => false,
    }
  }

  /// Deserializes a `Json` value into `T`. Returns `None` for `Buffer` values or
  /// type mismatches.
  pub fn deserialize<T: DeserializeOwned>(&self) -> Option<T> {
    match self {
      Self::Json(json) => serde_json::from_str(json).ok(),
      Self::Buffer(_) => None,
    }
  }

  pub fn as_str(&self) -> Option<Cow<'_, str>> {
    match self {
      Self::Json(json) => {
        if json.len() >= 2 && json.starts_with('"') && json.ends_with('"') {
          let inner = &json[1..json.len() - 1];
          if !inner.as_bytes().iter().any(|&b| b == b'\\' || b == b'"') {
            return Some(Cow::Borrowed(inner));
          }
          return serde_json::from_str::<String>(json).ok().map(Cow::Owned);
        }
        None
      }
      Self::Buffer(_) => None,
    }
  }

  pub fn as_bool(&self) -> Option<bool> {
    match self {
      Self::Json(json) => match json.as_ref() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
      },
      Self::Buffer(_) => None,
    }
  }

  pub fn as_i64(&self) -> Option<i64> {
    self.deserialize()
  }

  pub fn as_u64(&self) -> Option<u64> {
    self.deserialize()
  }

  pub fn as_f64(&self) -> Option<f64> {
    self.deserialize()
  }
}

impl From<String> for ExtraValue {
  fn from(value: String) -> Self {
    Self::from_serialize(&value).expect("String should serialize to compact JSON")
  }
}

impl From<&str> for ExtraValue {
  fn from(value: &str) -> Self {
    Self::from_serialize(value).expect("&str should serialize to compact JSON")
  }
}

impl From<bool> for ExtraValue {
  fn from(value: bool) -> Self {
    Self::Json((if value { "true" } else { "false" }).into())
  }
}

impl From<i64> for ExtraValue {
  fn from(value: i64) -> Self {
    Self::Json(value.to_string().into_boxed_str())
  }
}

impl From<u64> for ExtraValue {
  fn from(value: u64) -> Self {
    Self::Json(value.to_string().into_boxed_str())
  }
}

impl From<Vec<String>> for ExtraValue {
  fn from(value: Vec<String>) -> Self {
    Self::from_serialize(&value).expect("Vec<String> should serialize to compact JSON")
  }
}

/// Reusable store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo).
///
/// Keys are interned [`Atom`]s stored in insertion order ([`IndexAtomMap`]).
#[cacheable]
#[derive(Debug, Default)]
pub struct Extras {
  #[cacheable(with = AsMap<AsPreset>)]
  entries: IndexAtomMap<ExtraValue>,
}

impl Extras {
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&ExtraValue> {
    self.entries.get(key)
  }

  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self.entries.contains_key(key)
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &ExtraValue)> {
    self.entries.iter()
  }

  pub fn insert(
    &mut self,
    key: impl Into<Atom>,
    value: impl Into<ExtraValue>,
  ) -> Option<ExtraValue> {
    self.entries.insert(key.into(), value.into())
  }

  pub fn remove<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<ExtraValue> {
    self.entries.shift_remove(key)
  }

  pub fn clear(&mut self) {
    self.entries.clear();
  }

  /// Merges all entries from `other` into `self`, overwriting existing keys.
  pub fn extend(&mut self, other: Self) {
    for (key, value) in other.entries {
      self.entries.insert(key, value);
    }
  }

  /// Replaces the full map with `map`.
  pub fn replace(&mut self, map: IndexAtomMap<ExtraValue>) {
    self.entries = map;
  }
}
