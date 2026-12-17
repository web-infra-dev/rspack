use std::{borrow::Cow, ops::Deref};

use rspack_cacheable::{
  cacheable,
  with::{AsInner, AsMap, AsOption, AsPreset},
};
use rspack_intern::{Atom, AtomRef, IndexAtomMap};
use serde::{
  Serialize, Serializer,
  de::DeserializeOwned,
  ser::{Error as _, SerializeMap},
};
use serde_json::value::RawValue;

fn parse_json_str(json: &str) -> Option<Cow<'_, str>> {
  if json.len() >= 2 && json.starts_with('"') && json.ends_with('"') {
    let inner = &json[1..json.len() - 1];
    if !inner.as_bytes().iter().any(|&b| b == b'\\' || b == b'"') {
      return Some(Cow::Borrowed(inner));
    }
    return serde_json::from_str::<String>(json).ok().map(Cow::Owned);
  }
  None
}

/// Reusable store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo).
///
/// Keys are interned [`Atom`]s stored in insertion order ([`IndexAtomMap`]),
/// and values are stored as compact JSON text.
/// Backing storage is allocated on demand so empty instances occupy only one pointer (`None`).
/// `Clone` duplicates the map entries so cross-thread binding refresh can snapshot `extras`
/// outside the compiler borrow.
#[cacheable]
#[derive(Clone, Debug, Default)]
pub struct Extras {
  #[cacheable(with = AsOption<AsInner<AsMap<AsPreset>>>)]
  entries: Option<Box<IndexAtomMap<Box<str>>>>,
}

impl PartialEq for Extras {
  fn eq(&self, other: &Self) -> bool {
    match (self.entries.as_deref(), other.entries.as_deref()) {
      (None, None) => true,
      (Some(lhs), Some(rhs)) => lhs.deref() == rhs.deref(),
      _ => false,
    }
  }
}

impl Eq for Extras {}

impl Extras {
  #[inline]
  pub fn is_empty(&self) -> bool {
    self.entries.is_none()
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.entries.as_deref().map_or(0, |entries| entries.len())
  }

  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self
      .entries
      .as_deref()
      .is_some_and(|entries| entries.contains_key(key))
  }

  pub fn get_json<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&str> {
    self.entries.as_deref()?.get(key).map(Box::as_ref)
  }

  pub fn get_str<'a, 'key>(&'a self, key: impl Into<AtomRef<'key>>) -> Option<Cow<'a, str>> {
    self.get_json(key).and_then(parse_json_str)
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

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &str)> {
    self
      .entries
      .iter()
      .flat_map(|entries| entries.iter().map(|(k, v)| (k, v.as_ref())))
  }

  pub fn insert_json(
    &mut self,
    key: impl Into<Atom>,
    json: impl Into<Box<str>>,
  ) -> Option<Box<str>> {
    self
      .entries
      .get_or_insert_with(Default::default)
      .insert(key.into(), json.into())
  }

  pub fn insert_serialize<T: Serialize + ?Sized>(
    &mut self,
    key: impl Into<Atom>,
    value: &T,
  ) -> serde_json::Result<Option<Box<str>>> {
    let serialized = serde_json::to_string(value)?.into_boxed_str();
    Ok(
      self
        .entries
        .get_or_insert_with(Default::default)
        .insert(key.into(), serialized),
    )
  }

  pub fn remove<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<Box<str>> {
    let entries = self.entries.as_deref_mut()?;
    let removed = entries.shift_remove(key);
    if entries.is_empty() {
      self.entries = None;
    }
    removed
  }

  pub fn clear(&mut self) {
    self.entries = None;
  }

  /// Merges all entries from `other` into `self`, overwriting existing keys.
  pub fn extend(&mut self, other: Self) {
    let Some(other_entries) = other.entries else {
      return;
    };
    if other_entries.is_empty() {
      return;
    }
    let target = self.entries.get_or_insert_with(Default::default);
    for (key, value) in *other_entries {
      target.insert(key, value);
    }
  }

  /// Replaces the full map with `map`, dropping the heap allocation when empty.
  pub fn replace(&mut self, map: IndexAtomMap<Box<str>>) {
    if map.is_empty() {
      self.entries = None;
    } else {
      self.entries = Some(Box::new(map));
    }
  }
}

/// Serializes all entries into a single JSON object using borrowed [`RawValue`] segments.
impl Serialize for Extras {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    let mut map = serializer.serialize_map(Some(self.len()))?;
    for (key, json) in self.iter() {
      let raw = serde_json::from_str::<&RawValue>(json).map_err(S::Error::custom)?;
      map.serialize_entry(key.as_str(), raw)?;
    }
    map.end()
  }
}
