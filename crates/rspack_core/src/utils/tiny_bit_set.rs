use std::hash::Hash;

use fixedbitset::FixedBitSet;

/// The number of bits that fit into the inline `u64` representation.
const TINY_BITS: usize = u64::BITS as usize;

/// A small bitset that stores a handful of indices inline.
///
/// Bits below 64 fit in a `u64`. A lone higher bit fits in an index.
/// The representation is canonical:
///
/// * the inline `u64` is used if and only if every set bit is below 64;
/// * a singleton at index `>= 64` stores that index inline;
/// * a heap set has at least two members, including a bit at index `>= 64`,
///   and its domain ends at its highest set bit.
///
/// The representation is private so callers cannot construct non-canonical
/// values, which `Eq` and `Hash` rely on.
#[derive(Debug)]
pub struct TinyBitSet(TinyBitSetRepr);

#[derive(Debug)]
enum TinyBitSetRepr {
  Tiny(u64),
  Single(usize),
  // Keep the heap representation out of line: the enum stays 16 bytes even
  // though a `FixedBitSet` is larger, which matters because runtime bitmaps
  // are used as hash-map keys.
  Heap(Box<FixedBitSet>),
}

impl Default for TinyBitSet {
  fn default() -> Self {
    Self(TinyBitSetRepr::Tiny(0))
  }
}

impl Clone for TinyBitSet {
  fn clone(&self) -> Self {
    match &self.0 {
      TinyBitSetRepr::Tiny(bits) => Self(TinyBitSetRepr::Tiny(*bits)),
      TinyBitSetRepr::Single(index) => Self(TinyBitSetRepr::Single(*index)),
      TinyBitSetRepr::Heap(set) => clone_heap(set),
    }
  }
}

impl PartialEq for TinyBitSet {
  fn eq(&self, other: &Self) -> bool {
    match (&self.0, &other.0) {
      (TinyBitSetRepr::Tiny(a), TinyBitSetRepr::Tiny(b)) => a == b,
      (TinyBitSetRepr::Single(a), TinyBitSetRepr::Single(b)) => a == b,
      (TinyBitSetRepr::Heap(a), TinyBitSetRepr::Heap(b)) => a == b,
      _ => false,
    }
  }
}

impl Eq for TinyBitSet {}

impl std::hash::Hash for TinyBitSet {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    match &self.0 {
      TinyBitSetRepr::Tiny(bits) => {
        0u8.hash(state);
        bits.hash(state);
      }
      TinyBitSetRepr::Single(index) => {
        2u8.hash(state);
        index.hash(state);
      }
      TinyBitSetRepr::Heap(set) => hash_heap(set, state),
    }
  }
}

#[cold]
#[inline(never)]
fn clone_heap(set: &FixedBitSet) -> TinyBitSet {
  TinyBitSet(TinyBitSetRepr::Heap(Box::new(set.clone())))
}

#[cold]
#[inline(never)]
fn hash_heap<H: std::hash::Hasher>(set: &FixedBitSet, state: &mut H) {
  1u8.hash(state);
  set.hash(state);
}

#[cfg(allocative)]
impl rspack_allocative::Allocative for TinyBitSet {
  fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
    let mut visitor = visitor.enter_self_sized::<Self>();
    if let TinyBitSetRepr::Heap(set) = &self.0 {
      // Visit the bitset through its `Allocative` adapter so its buffer is
      // recorded as a separate heap allocation instead of inline bytes.
      visitor.visit_field(rspack_allocative::Key::new("heap"), set.as_ref());
    }
    visitor.exit();
  }
}

impl TinyBitSet {
  pub fn insert(&mut self, index: usize) {
    use TinyBitSetRepr::{Single, Tiny};
    match &mut self.0 {
      Tiny(bits) if index < TINY_BITS => *bits |= 1u64 << index,
      Tiny(0) => self.0 = Single(index),
      Single(previous) if *previous == index => {}
      _ => self.insert_slow(index),
    }
  }

  #[cold]
  #[inline(never)]
  fn insert_slow(&mut self, index: usize) {
    match &mut self.0 {
      TinyBitSetRepr::Tiny(bits) => {
        let mut set = FixedBitSet::with_capacity(index + 1);
        Self::insert_tiny(&mut set, *bits);
        set.insert(index);
        self.0 = TinyBitSetRepr::Heap(Box::new(set));
      }
      TinyBitSetRepr::Single(previous) => {
        let mut set = FixedBitSet::with_capacity(index.max(*previous) + 1);
        set.insert(*previous);
        set.insert(index);
        self.0 = TinyBitSetRepr::Heap(Box::new(set));
      }
      TinyBitSetRepr::Heap(set) => {
        if index >= set.len() {
          set.grow(index + 1);
        }
        set.insert(index);
      }
    }
  }

  #[inline]
  pub fn contains(&self, index: usize) -> bool {
    match &self.0 {
      TinyBitSetRepr::Tiny(bits) => index < TINY_BITS && (bits >> index) & 1 == 1,
      TinyBitSetRepr::Single(single) => *single == index,
      TinyBitSetRepr::Heap(set) => heap_contains(set, index),
    }
  }

  /// The number of set bits.
  #[inline]
  pub fn len(&self) -> usize {
    match &self.0 {
      TinyBitSetRepr::Tiny(bits) => bits.count_ones() as usize,
      TinyBitSetRepr::Single(_) => 1,
      TinyBitSetRepr::Heap(set) => heap_len(set),
    }
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    matches!(self.0, TinyBitSetRepr::Tiny(0))
  }

  /// Iterates the set bits in ascending order.
  #[inline]
  pub fn iter(&self) -> TinyBitSetIter<'_> {
    match &self.0 {
      TinyBitSetRepr::Tiny(bits) => TinyBitSetIter {
        bits: *bits,
        base: 0,
        blocks: [].iter(),
      },
      TinyBitSetRepr::Single(index) => TinyBitSetIter {
        bits: 1,
        base: *index,
        blocks: [].iter(),
      },
      TinyBitSetRepr::Heap(set) => TinyBitSetIter {
        bits: 0,
        base: 0usize.wrapping_sub(usize::BITS as usize),
        blocks: set.as_slice().iter(),
      },
    }
  }

  pub fn union(&self, other: &Self) -> Self {
    let mut result = self.clone();
    result.union_assign(other);
    result
  }

  /// Adds every bit of `other` to `self` in place.
  ///
  /// Unlike `union`, this does not clone a heap bitset of `self`, so repeated
  /// unions into the same set stay linear.
  pub fn union_assign(&mut self, other: &Self) {
    match (&mut self.0, &other.0) {
      (TinyBitSetRepr::Tiny(bits), TinyBitSetRepr::Tiny(other_bits)) => {
        *bits |= *other_bits;
      }
      _ => self.union_assign_slow(other),
    }
  }

  #[cold]
  #[inline(never)]
  fn union_assign_slow(&mut self, other: &Self) {
    match (&mut self.0, &other.0) {
      (_, TinyBitSetRepr::Single(index)) => self.insert(*index),
      (TinyBitSetRepr::Single(index), _) => {
        let index = *index;
        *self = other.clone();
        self.insert(index);
      }
      (TinyBitSetRepr::Heap(set), TinyBitSetRepr::Tiny(bits)) => {
        Self::insert_tiny(set, *bits);
      }
      (TinyBitSetRepr::Heap(set), TinyBitSetRepr::Heap(other_set)) => {
        if other_set.len() > set.len() {
          set.grow(other_set.len());
        }
        set.union_with(other_set);
      }
      (TinyBitSetRepr::Tiny(tiny), TinyBitSetRepr::Heap(set)) => {
        let mut set = set.as_ref().clone();
        Self::insert_tiny(&mut set, *tiny);
        self.0 = TinyBitSetRepr::Heap(Box::new(set));
      }
      _ => unreachable!("inline union handled by caller"),
    }
  }

  pub fn intersect(&self, other: &Self) -> Self {
    use TinyBitSetRepr::Tiny;
    match (&self.0, &other.0) {
      (Tiny(a), Tiny(b)) => Self(Tiny(a & b)),
      _ => self.intersect_slow(other),
    }
  }

  #[cold]
  #[inline(never)]
  fn intersect_slow(&self, other: &Self) -> Self {
    use TinyBitSetRepr::{Heap, Single, Tiny};
    match (&self.0, &other.0) {
      (Single(index), _) if other.contains(*index) => Self(Single(*index)),
      (_, Single(index)) if self.contains(*index) => Self(Single(*index)),
      (Single(_), _) | (_, Single(_)) => Self::default(),
      (Tiny(tiny), Heap(set)) | (Heap(set), Tiny(tiny)) => {
        let mut bits = 0u64;
        for bit in set.ones() {
          if bit >= TINY_BITS {
            break;
          }
          if (tiny >> bit) & 1 == 1 {
            bits |= 1u64 << bit;
          }
        }
        Self(Tiny(bits))
      }
      (Heap(a), Heap(b)) => {
        let mut set = a.as_ref().clone();
        set.intersect_with(b);
        Self::from_heap(set)
      }
      _ => unreachable!("inline intersect handled by caller"),
    }
  }

  pub fn difference(&self, other: &Self) -> Self {
    use TinyBitSetRepr::Tiny;
    match (&self.0, &other.0) {
      (Tiny(a), Tiny(b)) => Self(Tiny(a & !b)),
      _ => self.difference_slow(other),
    }
  }

  #[cold]
  #[inline(never)]
  fn difference_slow(&self, other: &Self) -> Self {
    use TinyBitSetRepr::{Heap, Single, Tiny};
    match (&self.0, &other.0) {
      (Single(index), _) if other.contains(*index) => Self::default(),
      (Single(_), _) | (Tiny(_), Single(_)) => self.clone(),
      (Heap(set), Single(index)) => {
        if !set.contains(*index) {
          return self.clone();
        }
        let mut set = set.as_ref().clone();
        set.set(*index, false);
        Self::from_heap(set)
      }
      (Tiny(tiny), Heap(set)) => {
        let mut bits = *tiny;
        for bit in set.ones() {
          if bit >= TINY_BITS {
            break;
          }
          bits &= !(1u64 << bit);
        }
        Self(Tiny(bits))
      }
      (Heap(set), Tiny(tiny)) => {
        let mut set = set.as_ref().clone();
        let mut rest = *tiny;
        while rest != 0 {
          let bit = rest.trailing_zeros() as usize;
          if bit < set.len() {
            set.set(bit, false);
          }
          rest &= rest - 1;
        }
        Self::from_heap(set)
      }
      (Heap(a), Heap(b)) => {
        let mut set = a.as_ref().clone();
        set.difference_with(b);
        Self::from_heap(set)
      }
      _ => unreachable!("inline difference handled by caller"),
    }
  }

  pub fn is_subset(&self, other: &Self) -> bool {
    use TinyBitSetRepr::Tiny;
    match (&self.0, &other.0) {
      (Tiny(a), Tiny(b)) => a & !b == 0,
      _ => self.is_subset_slow(other),
    }
  }

  #[cold]
  #[inline(never)]
  fn is_subset_slow(&self, other: &Self) -> bool {
    use TinyBitSetRepr::{Heap, Single, Tiny};
    match (&self.0, &other.0) {
      (Single(index), _) => other.contains(*index),
      (Tiny(bits), Single(_)) => *bits == 0,
      (Heap(_), Single(_)) => false,
      (Tiny(tiny), Heap(set)) => {
        let mut bits = *tiny;
        for bit in set.ones() {
          if bit >= TINY_BITS {
            break;
          }
          bits &= !(1u64 << bit);
        }
        bits == 0
      }
      // A `Heap` set has a bit that cannot be in a `Tiny` set.
      (Heap(_), Tiny(_)) => false,
      (Heap(a), Heap(b)) => a.is_subset(b),
      _ => unreachable!("inline subset check handled by caller"),
    }
  }

  pub fn is_superset(&self, other: &Self) -> bool {
    other.is_subset(self)
  }

  pub fn is_disjoint(&self, other: &Self) -> bool {
    use TinyBitSetRepr::Tiny;
    match (&self.0, &other.0) {
      (Tiny(a), Tiny(b)) => a & b == 0,
      _ => self.is_disjoint_slow(other),
    }
  }

  #[cold]
  #[inline(never)]
  fn is_disjoint_slow(&self, other: &Self) -> bool {
    use TinyBitSetRepr::{Heap, Single, Tiny};
    match (&self.0, &other.0) {
      (Single(index), _) => !other.contains(*index),
      (_, Single(index)) => !self.contains(*index),
      (Tiny(tiny), Heap(set)) | (Heap(set), Tiny(tiny)) => set
        .ones()
        .take_while(|bit| *bit < TINY_BITS)
        .all(|bit| (tiny >> bit) & 1 == 0),
      (Heap(a), Heap(b)) => a.is_disjoint(b),
      _ => unreachable!("inline disjoint check handled by caller"),
    }
  }

  #[cold]
  #[inline(never)]
  fn insert_tiny(set: &mut FixedBitSet, tiny: u64) {
    let mut rest = tiny;
    while rest != 0 {
      let bit = rest.trailing_zeros() as usize;
      set.insert(bit);
      rest &= rest - 1;
    }
  }

  /// Restores the canonical representation after building a `FixedBitSet`.
  #[cold]
  #[inline(never)]
  fn from_heap(set: FixedBitSet) -> Self {
    let Some(max) = set.maximum() else {
      return Self(TinyBitSetRepr::Tiny(0));
    };
    if max < TINY_BITS {
      let mut bits = 0u64;
      for bit in set.ones() {
        bits |= 1u64 << bit;
      }
      return Self(TinyBitSetRepr::Tiny(bits));
    }
    if set.minimum() == Some(max) {
      return Self(TinyBitSetRepr::Single(max));
    }
    if max + 1 == set.len() {
      return Self(TinyBitSetRepr::Heap(Box::new(set)));
    }
    let mut canonical = FixedBitSet::with_capacity(max + 1);
    for bit in set.ones() {
      canonical.insert(bit);
    }
    Self(TinyBitSetRepr::Heap(Box::new(canonical)))
  }
}

#[cold]
#[inline(never)]
fn heap_contains(set: &FixedBitSet, index: usize) -> bool {
  index < set.len() && set.contains(index)
}

#[cold]
#[inline(never)]
fn heap_len(set: &FixedBitSet) -> usize {
  set.count_ones(..)
}

pub struct TinyBitSetIter<'a> {
  /// The remaining bits of the current word.
  bits: u64,
  /// The index of bit 0 in `bits`.
  base: usize,
  /// Heap words for the multi-word representation.
  blocks: core::slice::Iter<'a, usize>,
}

impl Iterator for TinyBitSetIter<'_> {
  type Item = usize;

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    loop {
      if self.bits != 0 {
        let bit = self.bits.trailing_zeros() as usize;
        self.bits &= self.bits - 1;
        return Some(self.base + bit);
      }
      let &block = self.blocks.next()?;
      self.base = self.base.wrapping_add(usize::BITS as usize);
      if block != 0 {
        self.bits = block as u64;
      }
    }
  }
}
