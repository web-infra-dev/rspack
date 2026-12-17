use std::borrow::Cow;

use rspack_cacheable::{
  cacheable,
  with::{AsInner, AsOption, AsPreset},
};
use serde::{Serialize, de::DeserializeOwned};

/// Reusable store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo).
///
/// Backing storage is allocated on demand so empty instances occupy only one pointer (`None`).
/// `Clone` duplicates the map entries so cross-thread binding refresh can snapshot `extras`
/// outside the compiler borrow.
#[cacheable]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extras {
  #[cacheable(with = AsOption<AsInner<AsPreset>>)]
  entries: Option<Box<serde_json::Map<String, serde_json::Value>>>,
}

impl Extras {
  #[inline]
  pub fn is_empty(&self) -> bool {
    self.entries.is_none()
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.entries.as_deref().map_or(0, serde_json::Map::len)
  }

  pub fn contains_key(&self, key: &str) -> bool {
    self
      .entries
      .as_deref()
      .is_some_and(|entries| entries.contains_key(key))
  }

  pub fn get(&self, key: &str) -> Option<&serde_json::Value> {
    self.entries.as_deref()?.get(key)
  }

  pub fn get_str(&self, key: &str) -> Option<Cow<'_, str>> {
    self.get(key)?.as_str().map(Cow::Borrowed)
  }

  pub fn get_bool(&self, key: &str) -> Option<bool> {
    self.get(key)?.as_bool()
  }

  pub fn deserialize<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
    serde_json::from_value(self.get(key)?.clone()).ok()
  }

  pub fn iter(&self) -> impl Iterator<Item = (&str, &serde_json::Value)> {
    self
      .entries
      .iter()
      .flat_map(|entries| entries.iter().map(|(k, v)| (k.as_str(), v)))
  }

  pub fn insert(
    &mut self,
    key: impl Into<String>,
    value: serde_json::Value,
  ) -> Option<serde_json::Value> {
    self
      .entries
      .get_or_insert_with(Default::default)
      .insert(key.into(), value)
  }

  pub fn insert_serialize<T: Serialize + ?Sized>(
    &mut self,
    key: impl Into<String>,
    value: &T,
  ) -> serde_json::Result<Option<serde_json::Value>> {
    let serialized = serde_json::to_value(value)?;
    Ok(
      self
        .entries
        .get_or_insert_with(Default::default)
        .insert(key.into(), serialized),
    )
  }

  pub fn remove(&mut self, key: &str) -> Option<serde_json::Value> {
    let entries = self.entries.as_deref_mut()?;
    let removed = entries.remove(key);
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
  pub fn replace(&mut self, map: serde_json::Map<String, serde_json::Value>) {
    if map.is_empty() {
      self.entries = None;
    } else {
      self.entries = Some(Box::new(map));
    }
  }
}
