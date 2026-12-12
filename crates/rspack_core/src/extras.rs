use std::sync::atomic::{AtomicU32, Ordering};

use rspack_cacheable::{
  Result as CacheableResult, cacheable,
  with::{AsMap, AsMapConverter, AsPreset},
};
use rspack_intern::{Atom, AtomRef, IndexAtomMap};

#[derive(Debug, Default)]
struct ExtraEntry {
  value: serde_json::Value,
  version: u32,
}

#[derive(Debug)]
pub struct ExtrasPatch {
  pub version: u32,
  pub entries: Vec<(Atom, Option<u32>)>,
}

#[derive(Debug, Default)]
struct ExtrasEntries {
  map: IndexAtomMap<ExtraEntry>,
  version: u32,
}

impl Drop for ExtrasEntries {
  fn drop(&mut self) {
    // Replacing or dropping a non-empty Extras store (for example rebuilding a
    // module whose new BuildInfo has empty default extras) must advance the
    // global version watermark so cached JS wrappers do not stay pinned to the
    // previous epoch.
    if !self.map.is_empty() {
      Extras::next_version();
    }
  }
}

impl AsMapConverter for ExtrasEntries {
  type Key = Atom;
  type Value = serde_json::Value;

  fn len(&self) -> usize {
    self.map.len()
  }

  fn iter(&self) -> impl Iterator<Item = (&Self::Key, &Self::Value)> {
    self.map.iter().map(|(key, entry)| (key, &entry.value))
  }

  fn from(
    data: impl Iterator<Item = CacheableResult<(Self::Key, Self::Value)>>,
  ) -> CacheableResult<Self> {
    let entries = data.collect::<CacheableResult<Vec<_>>>()?;
    if entries.is_empty() {
      return Ok(Self::default());
    }
    // Allocate a fresh non-zero version for deserialized non-empty maps so
    // cached JS wrappers never confuse restored entries with an empty default
    // map or collide across consecutive builds.
    let version = Extras::next_version();
    let map = entries
      .into_iter()
      .map(|(key, value)| (key, ExtraEntry { value, version }))
      .collect();
    Ok(Self { map, version })
  }
}

/// Reusable versioned store for extensible JS/Rust properties (`Record<string, any>`)
/// on native-backed objects such as [`BuildInfo`](crate::BuildInfo) and
/// [`AssetInfo`](crate::AssetInfo).
///
/// Keys are interned [`Atom`]s stored in insertion order ([`IndexAtomMap`]),
/// and both the map and each entry carry monotonic global versions so cached JS
/// wrappers can lazily and incrementally sync individual keys or full snapshots.
#[cacheable]
#[derive(Debug, Default)]
pub struct Extras {
  #[cacheable(with = AsMap<AsPreset, AsPreset>)]
  entries: ExtrasEntries,
}

static NEXT_EXTRAS_VERSION: AtomicU32 = AtomicU32::new(1);

impl Extras {
  /// Returns the current global version watermark across all [`Extras`] stores.
  /// Any mutation to any [`Extras`] advances this value.
  #[inline]
  pub fn current_version() -> u32 {
    NEXT_EXTRAS_VERSION.load(Ordering::Acquire)
  }

  /// Advances the global version watermark across all [`Extras`] stores.
  /// Called at build/rebuild boundaries so cached JS wrappers re-check modules
  /// that may have been replaced by empty default [`Extras`] instances while
  /// previous instances remain alive in memory caches.
  #[inline]
  pub fn bump_global_version() -> u32 {
    Self::next_version()
  }

  fn next_version() -> u32 {
    loop {
      let version = NEXT_EXTRAS_VERSION.fetch_add(1, Ordering::AcqRel);
      // Reserve 0 strictly for empty default maps.
      if version != 0 {
        return version;
      }
    }
  }

  fn bump_version(version: &mut u32) -> u32 {
    let next = Self::next_version();
    *version = next;
    next
  }

  pub fn version(&self) -> u32 {
    self.entries.version
  }

  pub fn is_empty(&self) -> bool {
    self.entries.map.is_empty()
  }

  pub fn len(&self) -> usize {
    self.entries.map.len()
  }

  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&serde_json::Value> {
    self.entries.map.get(key).map(|entry| &entry.value)
  }

  pub fn get_entry<'key>(
    &self,
    key: impl Into<AtomRef<'key>>,
  ) -> Option<(&serde_json::Value, u32)> {
    self
      .entries
      .map
      .get(key)
      .map(|entry| (&entry.value, entry.version))
  }

  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self.entries.map.contains_key(key)
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &serde_json::Value)> {
    self
      .entries
      .map
      .iter()
      .map(|(key, entry)| (key, &entry.value))
  }

  pub fn iter_with_version(&self) -> impl Iterator<Item = (&Atom, &serde_json::Value, u32)> {
    self
      .entries
      .map
      .iter()
      .map(|(key, entry)| (key, &entry.value, entry.version))
  }

  pub fn insert(
    &mut self,
    key: impl Into<Atom>,
    value: serde_json::Value,
  ) -> Option<serde_json::Value> {
    let key = key.into();
    if let Some(entry) = self.entries.map.get_mut(&key) {
      if entry.value == value {
        return Some(value);
      }
      entry.version = Self::bump_version(&mut self.entries.version);
      return Some(std::mem::replace(&mut entry.value, value));
    }
    let version = Self::bump_version(&mut self.entries.version);
    self.entries.map.insert(key, ExtraEntry { value, version });
    None
  }

  pub fn remove<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<serde_json::Value> {
    let removed = self.entries.map.shift_remove(key).map(|entry| entry.value);
    if removed.is_some() {
      Self::bump_version(&mut self.entries.version);
    }
    removed
  }

  pub fn clear(&mut self) {
    if !self.entries.map.is_empty() {
      self.entries.map.clear();
      Self::bump_version(&mut self.entries.version);
    }
  }

  /// Merges all entries from `other` into `self`, overwriting existing keys
  /// when values differ and bumping versions at most once for the whole merge.
  pub fn extend(&mut self, mut other: Self) {
    let mut next_version = None;
    for (key, incoming) in std::mem::take(&mut other.entries.map) {
      match self.entries.map.get_mut(&key) {
        Some(entry) if entry.value == incoming.value => {}
        Some(entry) => {
          let version =
            *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
          entry.value = incoming.value;
          entry.version = version;
        }
        None => {
          let version =
            *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
          self.entries.map.insert(
            key,
            ExtraEntry {
              value: incoming.value,
              version,
            },
          );
        }
      }
    }
  }

  /// Replaces the full map, preserving per-key versions for unchanged values.
  /// Returns `true` if any key was added, removed, or modified.
  pub fn replace(&mut self, map: IndexAtomMap<serde_json::Value>) -> bool {
    let mut changed = false;
    self.entries.map.retain(|key, _| {
      let keep = map.contains_key(key);
      if !keep {
        changed = true;
      }
      keep
    });

    let mut next_version = None;
    for (key, value) in map {
      match self.entries.map.get_mut(&key) {
        Some(entry) if entry.value == value => {}
        Some(entry) => {
          let version =
            *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
          entry.value = value;
          entry.version = version;
          changed = true;
        }
        None => {
          let version =
            *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
          self.entries.map.insert(key, ExtraEntry { value, version });
          changed = true;
        }
      }
    }

    if changed && next_version.is_none() {
      Self::bump_version(&mut self.entries.version);
    }
    changed
  }

  /// Incrementally applies a batch of key updates/removals, preserving
  /// per-key versions for unchanged entries and leaving untouched keys intact.
  /// Returns the new global version and per-key version updates when at least
  /// one entry changed.
  pub fn apply_changes(
    &mut self,
    changes: impl IntoIterator<Item = (Atom, Option<serde_json::Value>)>,
  ) -> Option<ExtrasPatch> {
    let mut next_version = None;
    let mut entries = Vec::new();
    for (key, value) in changes {
      match value {
        Some(value) => match self.entries.map.get_mut(&key) {
          Some(entry) if entry.value == value => {}
          Some(entry) => {
            let version =
              *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
            entry.value = value;
            entry.version = version;
            entries.push((key, Some(version)));
          }
          None => {
            let version =
              *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
            self
              .entries
              .map
              .insert(key.clone(), ExtraEntry { value, version });
            entries.push((key, Some(version)));
          }
        },
        None => {
          if self.entries.map.shift_remove(&key).is_some() {
            let _ =
              *next_version.get_or_insert_with(|| Self::bump_version(&mut self.entries.version));
            entries.push((key, None));
          }
        }
      }
    }
    next_version.map(|version| ExtrasPatch { version, entries })
  }
}
