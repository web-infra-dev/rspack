use std::borrow::Borrow;

/// A small map backed by a sorted `Vec`.
///
/// It is intended for maps with a small number of entries, where avoiding the
/// code size of a hash map monomorphization matters more than O(log n) lookup
/// and O(n) insertion.
#[derive(Debug, Clone)]
pub struct BinarySearchMap<K, V> {
  entries: Vec<(K, V)>,
}

impl<K, V> Default for BinarySearchMap<K, V> {
  fn default() -> Self {
    Self {
      entries: Vec::new(),
    }
  }
}

impl<K: Ord, V> BinarySearchMap<K, V> {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub fn get<Q>(&self, key: &Q) -> Option<&V>
  where
    K: Borrow<Q>,
    Q: Ord + ?Sized,
  {
    self
      .entries
      .binary_search_by(|(candidate, _)| candidate.borrow().cmp(key))
      .ok()
      .map(|index| &self.entries[index].1)
  }

  /// Inserts or replaces `key`, keeping the entries sorted by key.
  pub fn insert(&mut self, key: K, value: V) -> Option<V> {
    let previous = match self
      .entries
      .binary_search_by(|(candidate, _)| candidate.cmp(&key))
    {
      Ok(index) => Some(std::mem::replace(&mut self.entries[index].1, value)),
      Err(index) => {
        self.entries.insert(index, (key, value));
        None
      }
    };
    debug_assert!(self.entries.is_sorted_by(|a, b| a.0 <= b.0));
    previous
  }

  pub fn iter(&self) -> std::slice::Iter<'_, (K, V)> {
    self.entries.iter()
  }

  pub fn get_index(&self, index: usize) -> Option<(&K, &V)> {
    self.entries.get(index).map(|(key, value)| (key, value))
  }
}
