use std::{borrow::Cow, ops::Deref};

use rspack_cacheable::{
  Result as CacheableResult, cacheable,
  with::{AsMap, AsMapConverter, AsPreset, Skip},
};
use rspack_intern::{Atom, AtomRef, IndexAtomMap};
use serde::{Serialize, de::DeserializeOwned};

/// Serialized JavaScript value stored in [`Extras`]:
/// - `json`: compact JSON text persisted to disk cache and readable by Rust plugins
///   (empty when the value has no JSON representation, e.g. top-level `BigInt` or circular objects).
/// - `buffer`: ephemeral binary payload produced by JS-side serialization (e.g. `v8.serialize`)
///   used only for in-process cross-thread worker syncing; skipped when serializing to persistent cache.
///
/// `Clone` duplicates the owned serialized bytes so binding refresh paths can snapshot
/// [`BuildInfo::extras`](crate::BuildInfo::extras) before releasing the compiler borrow.
#[cacheable]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SerializedJsValue {
  json: Box<str>,
  #[cacheable(with = Skip)]
  buffer: Option<Box<[u8]>>,
}

impl SerializedJsValue {
  pub fn new(json: impl Into<Box<str>>, buffer: Option<Box<[u8]>>) -> Self {
    Self {
      json: json.into(),
      buffer,
    }
  }

  pub fn from_json(json: impl Into<Box<str>>) -> Self {
    Self {
      json: json.into(),
      buffer: None,
    }
  }

  pub fn from_buffer(buffer: impl Into<Box<[u8]>>) -> Self {
    Self {
      json: Box::default(),
      buffer: Some(buffer.into()),
    }
  }

  /// Serializes any [`Serialize`] value into compact JSON text.
  pub fn from_serialize<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Self> {
    serde_json::to_string(value).map(|json| Self::from_json(json.into_boxed_str()))
  }

  #[inline]
  pub fn as_json(&self) -> Option<&str> {
    (!self.json.is_empty()).then_some(self.json.as_ref())
  }

  #[inline]
  pub fn as_buffer(&self) -> Option<&[u8]> {
    self.buffer.as_deref()
  }

  pub fn deserialize<T: DeserializeOwned>(&self) -> Option<T> {
    self
      .as_json()
      .and_then(|json| serde_json::from_str(json).ok())
  }

  pub fn as_str(&self) -> Option<Cow<'_, str>> {
    self.deserialize::<String>().map(Cow::Owned)
  }

  pub fn as_bool(&self) -> Option<bool> {
    match self.as_json()? {
      "true" => Some(true),
      "false" => Some(false),
      _ => None,
    }
  }
}

#[derive(Clone, Debug, Default)]
struct ExtrasMap(Option<Box<IndexAtomMap<SerializedJsValue>>>);

impl AsMapConverter for ExtrasMap {
  type Key = Atom;
  type Value = Box<str>;

  fn len(&self) -> usize {
    self.0.as_deref().map_or(0, |entries| {
      entries
        .values()
        .filter(|value| !value.json.is_empty())
        .count()
    })
  }

  fn iter(&self) -> impl Iterator<Item = (&Self::Key, &Self::Value)> {
    self.0.iter().flat_map(|entries| {
      entries
        .iter()
        .filter_map(|(key, value)| (!value.json.is_empty()).then_some((key, &value.json)))
    })
  }

  fn from(
    data: impl Iterator<Item = CacheableResult<(Self::Key, Self::Value)>>,
  ) -> CacheableResult<Self> {
    let (lower, _) = data.size_hint();
    let mut entries: Option<Box<IndexAtomMap<SerializedJsValue>>> =
      (lower > 0).then(|| Box::new(IndexAtomMap::with_capacity(lower)));
    for item in data {
      let (key, json) = item?;
      if !json.is_empty() {
        entries
          .get_or_insert_with(Default::default)
          .insert(key, SerializedJsValue::from_json(json));
      }
    }
    if entries.as_deref().is_some_and(|entries| entries.is_empty()) {
      entries = None;
    }
    Ok(Self(entries))
  }
}

/// Reusable store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo).
///
/// Keys are interned [`Atom`]s stored in insertion order ([`IndexAtomMap`]),
/// and values are stored as [`SerializedJsValue`] holding persisted JSON text and
/// an optional ephemeral binary buffer for cross-thread worker syncing.
/// Backing storage is allocated on demand so empty instances occupy only one pointer (`None`).
/// `Clone` duplicates the map entries so cross-thread binding refresh can snapshot `extras`
/// outside the compiler borrow.
#[cacheable]
#[derive(Clone, Debug, Default)]
pub struct Extras {
  #[cacheable(with = AsMap<AsPreset>)]
  entries: ExtrasMap,
}

impl PartialEq for Extras {
  fn eq(&self, other: &Self) -> bool {
    match (self.entries.0.as_deref(), other.entries.0.as_deref()) {
      (None, None) => true,
      (Some(lhs), None) => lhs.is_empty(),
      (None, Some(rhs)) => rhs.is_empty(),
      (Some(lhs), Some(rhs)) => lhs.deref() == rhs.deref(),
    }
  }
}

impl Eq for Extras {}

impl Extras {
  #[inline]
  pub fn is_empty(&self) -> bool {
    self
      .entries
      .0
      .as_deref()
      .is_none_or(|entries| entries.is_empty())
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.entries.0.as_deref().map_or(0, |entries| entries.len())
  }

  #[inline]
  pub fn reserve(&mut self, additional: usize) {
    if additional == 0 {
      return;
    }
    match self.entries.0.as_deref_mut() {
      Some(entries) => entries.reserve(additional),
      None => self.entries.0 = Some(Box::new(IndexAtomMap::with_capacity(additional))),
    }
  }

  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self
      .entries
      .0
      .as_deref()
      .is_some_and(|entries| entries.contains_key(key))
  }

  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&SerializedJsValue> {
    self.entries.0.as_deref()?.get(key)
  }

  pub fn get_json<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&str> {
    self.get(key).and_then(SerializedJsValue::as_json)
  }

  pub fn get_buffer<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&[u8]> {
    self.get(key).and_then(SerializedJsValue::as_buffer)
  }

  pub fn get_str<'a, 'key>(&'a self, key: impl Into<AtomRef<'key>>) -> Option<Cow<'a, str>> {
    self.deserialize::<String>(key).map(Cow::Owned)
  }

  pub fn get_bool<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<bool> {
    match self.get_json(key)? {
      "true" => Some(true),
      "false" => Some(false),
      _ => None,
    }
  }

  pub fn deserialize<'key, T: DeserializeOwned>(&self, key: impl Into<AtomRef<'key>>) -> Option<T> {
    let json = self.get_json(key)?;
    serde_json::from_str(json).ok()
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &SerializedJsValue)> {
    self.entries.0.iter().flat_map(|entries| entries.iter())
  }

  pub fn insert(
    &mut self,
    key: impl Into<Atom>,
    value: impl Into<SerializedJsValue>,
  ) -> Option<SerializedJsValue> {
    self
      .entries
      .0
      .get_or_insert_with(Default::default)
      .insert(key.into(), value.into())
  }

  pub fn insert_json(
    &mut self,
    key: impl Into<Atom>,
    json: impl Into<Box<str>>,
  ) -> Option<SerializedJsValue> {
    self.insert(key, SerializedJsValue::from_json(json))
  }

  pub fn insert_buffer(
    &mut self,
    key: impl Into<Atom>,
    buffer: impl Into<Box<[u8]>>,
  ) -> Option<SerializedJsValue> {
    self.insert(key, SerializedJsValue::from_buffer(buffer))
  }

  pub fn insert_serialize<T: Serialize + ?Sized>(
    &mut self,
    key: impl Into<Atom>,
    value: &T,
  ) -> serde_json::Result<Option<SerializedJsValue>> {
    let serialized = SerializedJsValue::from_serialize(value)?;
    Ok(self.insert(key, serialized))
  }

  pub fn remove<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<SerializedJsValue> {
    let entries = self.entries.0.as_deref_mut()?;
    let removed = entries.shift_remove(key);
    if entries.is_empty() {
      self.entries.0 = None;
    }
    removed
  }

  pub fn clear(&mut self) {
    self.entries.0 = None;
  }

  /// Merges all entries from `other` into `self`, overwriting existing keys.
  pub fn extend(&mut self, other: Self) {
    let Some(other_entries) = other.entries.0 else {
      return;
    };
    if other_entries.is_empty() {
      return;
    }
    let target = self.entries.0.get_or_insert_with(Default::default);
    target.extend(*other_entries);
  }

  /// Replaces the full map with `map`, dropping the heap allocation when empty.
  pub fn replace(&mut self, map: IndexAtomMap<SerializedJsValue>) {
    if map.is_empty() {
      self.entries.0 = None;
    } else {
      self.entries.0 = Some(Box::new(map));
    }
  }
}
