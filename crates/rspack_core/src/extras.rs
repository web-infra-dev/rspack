use rspack_cacheable::{
  cacheable,
  with::{AsMap, AsPreset},
};
use rspack_intern::{Atom, AtomRef, IndexAtomMap};
use serde_json::Value;

/// Reusable store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo).
///
/// Keys are interned [`Atom`]s stored in insertion order ([`IndexAtomMap`]).
#[cacheable]
#[derive(Debug, Default)]
pub struct Extras {
  #[cacheable(with = AsMap<AsPreset, AsPreset>)]
  entries: IndexAtomMap<Value>,
}

impl Extras {
  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&Value> {
    self.entries.get(key)
  }

  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self.entries.contains_key(key)
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &Value)> {
    self.entries.iter()
  }

  pub fn insert(&mut self, key: impl Into<Atom>, value: impl Into<Value>) -> Option<Value> {
    self.entries.insert(key.into(), value.into())
  }

  pub fn remove<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<Value> {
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
  pub fn replace(&mut self, map: IndexAtomMap<Value>) {
    self.entries = map;
  }
}
