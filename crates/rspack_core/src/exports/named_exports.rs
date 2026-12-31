use either::Either;
use rspack_intern::Atom;
use rspack_util::fx_hash::FxIndexMap;
use smallvec::SmallVec;

use super::ExportInfoData;

/// Named exports of one module.
///
/// Small modules keep up to [`INLINE_EXPORTS`] entries in a sorted `SmallVec`
/// (with 0..=1 entries stored completely inline and zero heap allocation).
/// Lookups scan linearly using `Atom` equality (word/pointer comparison without
/// `memcmp`). Once a module exceeds [`INLINE_EXPORTS`], entries spill to a
/// boxed [`FxIndexMap`] for `O(1)` hash-indexed lookups while keeping the enum
/// size unchanged. Both variants iterate in ascending key order by default.
#[derive(Debug, Clone)]
pub enum NamedExports {
  Inline(SmallVec<[(Atom, ExportInfoData); 1]>),
  Spilled(Box<FxIndexMap<Atom, ExportInfoData>>),
}

/// Number of exports kept in the sorted inline vector before spilling to a
/// boxed [`FxIndexMap`].
const INLINE_EXPORTS: usize = 8;

impl Default for NamedExports {
  #[inline]
  fn default() -> Self {
    Self::Inline(SmallVec::new())
  }
}

impl NamedExports {
  fn spill_from_inline(
    exports: &mut SmallVec<[(Atom, ExportInfoData); 1]>,
    extra_name: Atom,
    extra_info: ExportInfoData,
  ) -> FxIndexMap<Atom, ExportInfoData> {
    let mut map = FxIndexMap::with_capacity_and_hasher(exports.len() + 1, Default::default());
    for (key, value) in exports.drain(..) {
      map.insert(key, value);
    }
    map.insert(extra_name, extra_info);
    map
  }

  #[inline]
  pub fn len(&self) -> usize {
    match self {
      Self::Inline(exports) => exports.len(),
      Self::Spilled(exports) => exports.len(),
    }
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    match self {
      Self::Inline(exports) => exports.is_empty(),
      Self::Spilled(exports) => exports.is_empty(),
    }
  }

  #[inline]
  pub fn get(&self, name: &Atom) -> Option<&ExportInfoData> {
    match self {
      Self::Inline(exports) => exports
        .iter()
        .find_map(|(key, info)| (key == name).then_some(info)),
      Self::Spilled(exports) => exports.get(name),
    }
  }

  #[inline]
  pub fn get_mut(&mut self, name: &Atom) -> Option<&mut ExportInfoData> {
    match self {
      Self::Inline(exports) => exports
        .iter_mut()
        .find_map(|(key, info)| (key == name).then_some(info)),
      Self::Spilled(exports) => exports.get_mut(name),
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
          let insert_idx = exports
            .binary_search_by(|(key, _)| key.cmp(name))
            .expect_err("absent key must not match binary search");
          exports.insert(insert_idx, (name.clone(), f()));
          let Self::Inline(exports) = self else {
            unreachable!()
          };
          return &mut exports[insert_idx].1;
        }
        let spilled = Box::new(Self::spill_from_inline(exports, name.clone(), f()));
        let last_index = spilled.len() - 1;
        *self = Self::Spilled(spilled);
        let Self::Spilled(spilled) = self else {
          unreachable!()
        };
        spilled
          .get_index_mut(last_index)
          .expect("newly inserted entry must exist")
          .1
      }
      Self::Spilled(exports) => {
        if let Some(index) = exports.get_index_of(name) {
          return exports
            .get_index_mut(index)
            .expect("index returned by get_index_of must exist")
            .1;
        }
        let (index, _) = exports.insert_full(name.clone(), f());
        exports
          .get_index_mut(index)
          .expect("just inserted entry must exist")
          .1
      }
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
        let spilled = Box::new(Self::spill_from_inline(exports, name, info));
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
      Self::Spilled(exports) => exports.swap_remove(name),
    }
  }

  #[inline]
  pub fn clear(&mut self) {
    match self {
      Self::Inline(exports) => exports.clear(),
      Self::Spilled(exports) => exports.clear(),
    }
  }

  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &ExportInfoData)> {
    match self {
      Self::Inline(exports) => Either::Left(exports.iter().map(|(key, info)| (key, info))),
      Self::Spilled(exports) => {
        let mut entries: Vec<(&Atom, &ExportInfoData)> = exports.iter().collect();
        entries.sort_unstable_by_key(|(a, _)| *a);
        Either::Right(entries.into_iter())
      }
    }
  }

  pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Atom, &mut ExportInfoData)> {
    match self {
      Self::Inline(exports) => Either::Left(exports.iter_mut().map(|(key, info)| (&*key, info))),
      Self::Spilled(exports) => {
        exports.sort_unstable_keys();
        Either::Right(exports.iter_mut())
      }
    }
  }

  pub fn values(&self) -> impl Iterator<Item = &ExportInfoData> {
    self.iter().map(|(_, info)| info)
  }

  /// Returns `true` when [`Self::values_unordered`] already yields entries in
  /// ascending key order.
  #[inline]
  pub fn is_unordered_sorted(&self) -> bool {
    matches!(self, Self::Inline(_))
  }

  /// Skip allocating and sorting spilled entries for order-independent checks.
  #[inline]
  pub fn values_unordered(&self) -> impl Iterator<Item = &ExportInfoData> {
    match self {
      Self::Inline(exports) => Either::Left(exports.iter().map(|(_, info)| info)),
      Self::Spilled(exports) => Either::Right(exports.values()),
    }
  }

  pub fn values_mut(&mut self) -> impl Iterator<Item = &mut ExportInfoData> {
    self.iter_mut().map(|(_, info)| info)
  }

  pub fn keys(&self) -> impl Iterator<Item = &Atom> {
    self.iter().map(|(key, _)| key)
  }
}
