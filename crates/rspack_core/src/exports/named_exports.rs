use std::sync::OnceLock;

use rspack_intern::Atom;
use rspack_util::fx_hash::FxIndexMap;
use smallvec::SmallVec;

use super::ExportInfoData;

/// Hash-indexed backing storage for modules with more than [`INLINE_EXPORTS`] named exports.
///
/// Lookups and insertions use [`FxIndexMap`] keyed by [`Atom`]'s precomputed
/// hash instead of `BTreeMap`'s `O(log n)` string comparisons. Iteration still
/// yields entries in ascending key order: `&mut self` iteration sorts the map
/// in place once, while `&self` iteration caches a sorted index permutation
/// lazily in `sorted_order` when the map is not yet ordered.
#[derive(Debug)]
pub struct SpilledExports {
  map: FxIndexMap<Atom, ExportInfoData>,
  sorted: bool,
  sorted_order: OnceLock<Box<[u32]>>,
}

impl Clone for SpilledExports {
  fn clone(&self) -> Self {
    Self {
      map: self.map.clone(),
      sorted: self.sorted,
      sorted_order: OnceLock::new(),
    }
  }
}

impl SpilledExports {
  fn from_inline(
    exports: &mut SmallVec<[(Atom, ExportInfoData); 1]>,
    extra_name: Atom,
    extra_info: ExportInfoData,
  ) -> Self {
    let mut map = FxIndexMap::with_capacity_and_hasher(exports.len() + 1, Default::default());
    for (key, value) in exports.drain(..) {
      map.insert(key, value);
    }
    let sorted = map.last().is_none_or(|(last, _)| *last < extra_name);
    map.insert(extra_name, extra_info);
    Self {
      map,
      sorted,
      sorted_order: OnceLock::new(),
    }
  }

  #[inline]
  fn insert(&mut self, name: Atom, info: ExportInfoData) -> Option<ExportInfoData> {
    if let Some(existing) = self.map.get_mut(&name) {
      return Some(std::mem::replace(existing, info));
    }
    if self.sorted && self.map.last().is_some_and(|(last, _)| *last >= name) {
      self.sorted = false;
      self.sorted_order.take();
    } else if !self.sorted {
      self.sorted_order.take();
    }
    self.map.insert(name, info);
    None
  }

  #[inline]
  fn get_or_insert_with(
    &mut self,
    name: &Atom,
    f: impl FnOnce() -> ExportInfoData,
  ) -> &mut ExportInfoData {
    if let Some(index) = self.map.get_index_of(name) {
      return self
        .map
        .get_index_mut(index)
        .expect("index returned by get_index_of must exist")
        .1;
    }
    if self.sorted && self.map.last().is_some_and(|(last, _)| last >= name) {
      self.sorted = false;
      self.sorted_order.take();
    } else if !self.sorted {
      self.sorted_order.take();
    }
    let (index, _) = self.map.insert_full(name.clone(), f());
    self
      .map
      .get_index_mut(index)
      .expect("just inserted entry must exist")
      .1
  }

  #[inline]
  fn remove(&mut self, name: &Atom) -> Option<ExportInfoData> {
    let removed = self.map.swap_remove(name)?;
    self.sorted = self.map.len() <= 1;
    self.sorted_order.take();
    Some(removed)
  }

  fn sorted_order(&self) -> &[u32] {
    self.sorted_order.get_or_init(|| {
      let mut order: Vec<u32> =
        (0..u32::try_from(self.map.len()).expect("exports count fits u32")).collect();
      order.sort_unstable_by(|&a, &b| {
        let ka = self
          .map
          .get_index(a as usize)
          .expect("valid export index")
          .0;
        let kb = self
          .map
          .get_index(b as usize)
          .expect("valid export index")
          .0;
        ka.cmp(kb)
      });
      order.into_boxed_slice()
    })
  }

  fn ensure_sorted(&mut self) {
    if !self.sorted {
      self.map.sort_unstable_keys();
      self.sorted = true;
      self.sorted_order.take();
    }
  }
}

/// Named exports of one module.
///
/// Small modules keep up to [`INLINE_EXPORTS`] entries in a sorted `SmallVec`
/// (with 0..=1 entries stored completely inline and zero heap allocation).
/// Lookups scan linearly using `Atom` equality (word/pointer comparison without
/// `memcmp`). Once a module exceeds [`INLINE_EXPORTS`], entries spill to a
/// boxed [`SpilledExports`] (`FxIndexMap`) for `O(1)` hash-indexed lookups
/// while preserving ascending key order on iteration and keeping the enum size
/// unchanged.
#[derive(Debug, Clone)]
pub enum NamedExports {
  Inline(SmallVec<[(Atom, ExportInfoData); 1]>),
  Spilled(Box<SpilledExports>),
}

/// Number of exports kept in the sorted inline vector before spilling to
/// [`SpilledExports`].
const INLINE_EXPORTS: usize = 8;

impl Default for NamedExports {
  #[inline]
  fn default() -> Self {
    Self::Inline(SmallVec::new())
  }
}

enum NamedExportsIter<'a> {
  Inline(std::slice::Iter<'a, (Atom, ExportInfoData)>),
  Direct(indexmap::map::Iter<'a, Atom, ExportInfoData>),
  Ordered {
    map: &'a FxIndexMap<Atom, ExportInfoData>,
    order: std::slice::Iter<'a, u32>,
  },
}

impl<'a> Iterator for NamedExportsIter<'a> {
  type Item = (&'a Atom, &'a ExportInfoData);

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    match self {
      Self::Inline(iter) => iter.next().map(|(k, v)| (k, v)),
      Self::Direct(iter) => iter.next(),
      Self::Ordered { map, order } => {
        let idx = *order.next()? as usize;
        map.get_index(idx)
      }
    }
  }

  #[inline]
  fn size_hint(&self) -> (usize, Option<usize>) {
    let len = match self {
      Self::Inline(iter) => iter.len(),
      Self::Direct(iter) => iter.len(),
      Self::Ordered { order, .. } => order.len(),
    };
    (len, Some(len))
  }
}

enum NamedExportsIterMut<'a> {
  Inline(std::slice::IterMut<'a, (Atom, ExportInfoData)>),
  Direct(indexmap::map::IterMut<'a, Atom, ExportInfoData>),
}

impl<'a> Iterator for NamedExportsIterMut<'a> {
  type Item = (&'a Atom, &'a mut ExportInfoData);

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    match self {
      Self::Inline(iter) => iter.next().map(|(k, v)| (&*k, v)),
      Self::Direct(iter) => iter.next(),
    }
  }

  #[inline]
  fn size_hint(&self) -> (usize, Option<usize>) {
    let len = match self {
      Self::Inline(iter) => iter.len(),
      Self::Direct(iter) => iter.len(),
    };
    (len, Some(len))
  }
}

impl NamedExports {
  #[inline]
  pub fn len(&self) -> usize {
    match self {
      Self::Inline(exports) => exports.len(),
      Self::Spilled(exports) => exports.map.len(),
    }
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    match self {
      Self::Inline(exports) => exports.is_empty(),
      Self::Spilled(exports) => exports.map.is_empty(),
    }
  }

  #[inline]
  pub fn get(&self, name: &Atom) -> Option<&ExportInfoData> {
    match self {
      Self::Inline(exports) => exports
        .iter()
        .find_map(|(key, info)| (key == name).then_some(info)),
      Self::Spilled(exports) => exports.map.get(name),
    }
  }

  #[inline]
  pub fn get_mut(&mut self, name: &Atom) -> Option<&mut ExportInfoData> {
    match self {
      Self::Inline(exports) => exports
        .iter_mut()
        .find_map(|(key, info)| (key == name).then_some(info)),
      Self::Spilled(exports) => exports.map.get_mut(name),
    }
  }

  #[inline]
  pub fn get_or_insert_with(
    &mut self,
    name: &Atom,
    f: impl FnOnce() -> ExportInfoData,
  ) -> &mut ExportInfoData {
    match self {
      Self::Inline(exports) => {
        if let Some(index) = exports.iter().position(|(key, _)| key == name) {
          let Self::Inline(exports) = self else {
            unreachable!()
          };
          return &mut exports[index].1;
        }
        if exports.len() < INLINE_EXPORTS {
          let Self::Inline(exports) = self else {
            unreachable!()
          };
          let insert_idx = exports
            .binary_search_by(|(key, _)| key.cmp(name))
            .expect_err("absent key must not match binary search");
          exports.insert(insert_idx, (name.clone(), f()));
          return &mut exports[insert_idx].1;
        }
        let spilled = Box::new(SpilledExports::from_inline(exports, name.clone(), f()));
        let last_index = spilled.map.len() - 1;
        *self = Self::Spilled(spilled);
        let Self::Spilled(spilled) = self else {
          unreachable!()
        };
        spilled
          .map
          .get_index_mut(last_index)
          .expect("newly inserted entry must exist")
          .1
      }
      Self::Spilled(exports) => exports.get_or_insert_with(name, f),
    }
  }

  pub fn insert(&mut self, name: Atom, info: ExportInfoData) -> Option<ExportInfoData> {
    match self {
      Self::Inline(exports) => {
        if let Some(index) = exports.iter().position(|(key, _)| *key == name) {
          return Some(std::mem::replace(&mut exports[index].1, info));
        }
        if exports.len() < INLINE_EXPORTS {
          let insert_idx = exports
            .binary_search_by(|(key, _)| key.cmp(&name))
            .expect_err("absent key must not match binary search");
          exports.insert(insert_idx, (name, info));
          return None;
        }
        let spilled = Box::new(SpilledExports::from_inline(exports, name, info));
        *self = Self::Spilled(spilled);
        None
      }
      Self::Spilled(exports) => exports.insert(name, info),
    }
  }

  #[inline]
  pub fn remove(&mut self, name: &Atom) -> Option<ExportInfoData> {
    match self {
      Self::Inline(exports) => exports
        .iter()
        .position(|(key, _)| key == name)
        .map(|index| exports.remove(index).1),
      Self::Spilled(exports) => exports.remove(name),
    }
  }

  #[inline]
  pub fn clear(&mut self) {
    match self {
      Self::Inline(exports) => exports.clear(),
      Self::Spilled(_) => *self = Self::default(),
    }
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &ExportInfoData)> {
    match self {
      Self::Inline(exports) => NamedExportsIter::Inline(exports.iter()),
      Self::Spilled(exports) if exports.sorted => NamedExportsIter::Direct(exports.map.iter()),
      Self::Spilled(exports) => NamedExportsIter::Ordered {
        map: &exports.map,
        order: exports.sorted_order().iter(),
      },
    }
  }

  pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Atom, &mut ExportInfoData)> {
    match self {
      Self::Inline(exports) => NamedExportsIterMut::Inline(exports.iter_mut()),
      Self::Spilled(exports) => {
        exports.ensure_sorted();
        NamedExportsIterMut::Direct(exports.map.iter_mut())
      }
    }
  }

  pub fn values(&self) -> impl Iterator<Item = &ExportInfoData> {
    self.iter().map(|(_, info)| info)
  }

  pub fn values_mut(&mut self) -> impl Iterator<Item = &mut ExportInfoData> {
    self.iter_mut().map(|(_, info)| info)
  }

  pub fn keys(&self) -> impl Iterator<Item = &Atom> {
    self.iter().map(|(key, _)| key)
  }
}
