//! Dense chunk coordinates keep a set operation to a short contiguous word scan.
//! All bitmaps participating in one index have the same width.
//!
//! Bitmaps up to 128 chunks are stored inline to avoid per-bitmap heap allocations
//! and pointer indirection in O(N^2) intersection discovery; wider bitmaps fall
//! back to a boxed word slice.

use std::hash::{Hash, Hasher};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ChunkBitmap {
  Inline1(u64),
  Inline2([u64; 2]),
  Heap(Box<[u64]>),
}

impl Hash for ChunkBitmap {
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    match self {
      Self::Inline1(word) => state.write_u64(*word),
      Self::Inline2([w0, w1]) => {
        state.write_u64(*w0);
        state.write_u64(*w1);
      }
      Self::Heap(words) => {
        for &word in words {
          state.write_u64(word);
        }
      }
    }
  }
}

#[inline(always)]
pub(super) fn count_ones_u64(word: u64) -> usize {
  word.count_ones() as usize
}

#[inline]
fn assign_intersection_slice(out: &mut [u64], left: &[u64], right: &[u64]) -> usize {
  let len = out.len();
  debug_assert_eq!(len, left.len());
  debug_assert_eq!(len, right.len());
  let left = &left[..len];
  let right = &right[..len];
  let mut count = 0usize;
  for i in 0..len {
    let inter = left[i] & right[i];
    out[i] = inter;
    count += inter.count_ones() as usize;
  }
  count
}

#[inline]
fn assign_intersection_excluding_slice(
  out: &mut [u64],
  left: &[u64],
  right: &[u64],
  excluded: &[u64],
) -> Option<usize> {
  let len = out.len();
  debug_assert_eq!(len, left.len());
  debug_assert_eq!(len, right.len());
  debug_assert_eq!(len, excluded.len());
  let left = &left[..len];
  let right = &right[..len];
  let excluded = &excluded[..len];
  let mut count = 0usize;
  for i in 0..len {
    let inter = left[i] & right[i];
    if inter & excluded[i] != 0 {
      return None;
    }
    out[i] = inter;
    count += inter.count_ones() as usize;
  }
  Some(count)
}

impl ChunkBitmap {
  #[inline]
  pub(super) fn new(width: usize) -> Self {
    match width.div_ceil(64) {
      0 | 1 => Self::Inline1(0),
      2 => Self::Inline2([0; 2]),
      words => Self::Heap(vec![0; words].into_boxed_slice()),
    }
  }

  #[inline]
  pub(super) fn as_u64(&self) -> Option<u64> {
    match self {
      Self::Inline1(word) => Some(*word),
      _ => None,
    }
  }

  #[inline]
  pub(super) fn as_words(&self) -> &[u64] {
    match self {
      Self::Inline1(word) => std::slice::from_ref(word),
      Self::Inline2(words) => words.as_slice(),
      Self::Heap(words) => words,
    }
  }

  #[inline]
  pub(super) fn insert(&mut self, bit: usize) {
    match self {
      Self::Inline1(word) => {
        debug_assert!(bit < 64);
        *word |= 1u64 << bit;
      }
      Self::Inline2(words) => {
        words[bit / 64] |= 1u64 << (bit % 64);
      }
      Self::Heap(words) => {
        words[bit / 64] |= 1u64 << (bit % 64);
      }
    }
  }

  #[inline]
  pub(super) fn is_subset(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Inline1(left), Self::Inline1(right)) => left & !right == 0,
      (Self::Inline2([l0, l1]), Self::Inline2([r0, r1])) => ((l0 & !r0) | (l1 & !r1)) == 0,
      (Self::Heap(left), Self::Heap(right)) => {
        let len = left.len();
        debug_assert_eq!(len, right.len());
        let right = &right[..len];
        for i in 0..len {
          if left[i] & !right[i] != 0 {
            return false;
          }
        }
        true
      }
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  #[inline]
  pub(super) fn assign_intersection(&mut self, left: &Self, right: &Self) -> usize {
    match (self, left, right) {
      (Self::Inline1(out), Self::Inline1(l), Self::Inline1(r)) => {
        let inter = l & r;
        *out = inter;
        count_ones_u64(inter)
      }
      (Self::Inline2(out), Self::Inline2(l), Self::Inline2(r)) => {
        let i0 = l[0] & r[0];
        let i1 = l[1] & r[1];
        out[0] = i0;
        out[1] = i1;
        count_ones_u64(i0) + count_ones_u64(i1)
      }
      (Self::Heap(out), Self::Heap(l), Self::Heap(r)) => assign_intersection_slice(out, l, r),
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  // minChunks = 1 needs three predicates, not a population count for every
  // word. Both differences must be nonempty to exclude either original set.
  // A rejected intersection leaves scratch incomplete and must not be used.
  #[inline]
  pub(super) fn assign_nonempty_proper_intersection<const EXCLUDE: bool>(
    &mut self,
    left: &Self,
    right: &Self,
    excluded: &Self,
  ) -> bool {
    match (self, left, right, excluded) {
      (Self::Inline1(out), Self::Inline1(l), Self::Inline1(r), Self::Inline1(e)) => {
        let inter = l & r;
        *out = inter;
        if EXCLUDE && inter & e != 0 {
          return false;
        }
        inter != 0 && inter != *l && inter != *r
      }
      (Self::Inline2(out), Self::Inline2(l), Self::Inline2(r), Self::Inline2(e)) => {
        let i0 = l[0] & r[0];
        let i1 = l[1] & r[1];
        out[0] = i0;
        out[1] = i1;
        if EXCLUDE && ((i0 & e[0]) | (i1 & e[1])) != 0 {
          return false;
        }
        (i0 | i1) != 0 && ((l[0] ^ i0) | (l[1] ^ i1)) != 0 && ((r[0] ^ i0) | (r[1] ^ i1)) != 0
      }
      (Self::Heap(out), Self::Heap(left), Self::Heap(right), Self::Heap(excluded)) => {
        let len = out.len();
        debug_assert_eq!(len, left.len());
        debug_assert_eq!(len, right.len());
        debug_assert_eq!(len, excluded.len());
        let left = &left[..len];
        let right = &right[..len];
        let excluded = &excluded[..len];
        let (mut common, mut left_difference, mut right_difference) = (0u64, 0u64, 0u64);
        for i in 0..len {
          let l = left[i];
          let r = right[i];
          let inter = l & r;
          if EXCLUDE && inter & excluded[i] != 0 {
            return false;
          }
          out[i] = inter;
          common |= inter;
          left_difference |= l ^ inter;
          right_difference |= r ^ inter;
        }
        common != 0 && left_difference != 0 && right_difference != 0
      }
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  // A rejected word proves that every supporting row together is too small.
  // On rejection the scratch contents are incomplete and must not be published.
  #[inline]
  pub(super) fn assign_intersection_excluding(
    &mut self,
    left: &Self,
    right: &Self,
    excluded: &Self,
  ) -> Option<usize> {
    match (self, left, right, excluded) {
      (Self::Inline1(out), Self::Inline1(l), Self::Inline1(r), Self::Inline1(e)) => {
        let inter = l & r;
        if inter & e != 0 {
          return None;
        }
        *out = inter;
        Some(count_ones_u64(inter))
      }
      (Self::Inline2(out), Self::Inline2(l), Self::Inline2(r), Self::Inline2(e)) => {
        let i0 = l[0] & r[0];
        let i1 = l[1] & r[1];
        if ((i0 & e[0]) | (i1 & e[1])) != 0 {
          return None;
        }
        out[0] = i0;
        out[1] = i1;
        Some(count_ones_u64(i0) + count_ones_u64(i1))
      }
      (Self::Heap(out), Self::Heap(l), Self::Heap(r), Self::Heap(e)) => {
        assign_intersection_excluding_slice(out, l, r, e)
      }
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  #[inline]
  pub(super) fn assign(&mut self, other: &Self) {
    match (self, other) {
      (Self::Inline1(dst), Self::Inline1(src)) => *dst = *src,
      (Self::Inline2(dst), Self::Inline2(src)) => *dst = *src,
      (Self::Heap(dst), Self::Heap(src)) => dst.copy_from_slice(src),
      (dst, src) => *dst = src.clone(),
    }
  }

  #[inline]
  pub(super) fn equals_intersection(&self, left: &Self, right: &Self) -> bool {
    match (self, left, right) {
      (Self::Inline1(v), Self::Inline1(l), Self::Inline1(r)) => *v == (l & r),
      (Self::Inline2(v), Self::Inline2(l), Self::Inline2(r)) => {
        ((v[0] ^ (l[0] & r[0])) | (v[1] ^ (l[1] & r[1]))) == 0
      }
      (Self::Heap(value), Self::Heap(left), Self::Heap(right)) => {
        let len = value.len();
        debug_assert_eq!(len, left.len());
        debug_assert_eq!(len, right.len());
        let left = &left[..len];
        let right = &right[..len];
        for i in 0..len {
          if value[i] != (left[i] & right[i]) {
            return false;
          }
        }
        true
      }
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  #[inline]
  pub(super) fn intersect_assign(&mut self, other: &Self) -> bool {
    match (self, other) {
      (Self::Inline1(left), Self::Inline1(right)) => {
        *left &= *right;
        *left != 0
      }
      (Self::Inline2(left), Self::Inline2(right)) => {
        left[0] &= right[0];
        left[1] &= right[1];
        (left[0] | left[1]) != 0
      }
      (Self::Heap(left), Self::Heap(right)) => {
        let len = left.len();
        debug_assert_eq!(len, right.len());
        let right = &right[..len];
        let mut remaining = 0u64;
        for i in 0..len {
          left[i] &= right[i];
          remaining |= left[i];
        }
        remaining != 0
      }
      _ => unreachable!("all bitmaps in one index have the same width"),
    }
  }

  #[inline]
  pub(super) fn ones(&self) -> impl Iterator<Item = usize> + '_ {
    self
      .as_words()
      .iter()
      .copied()
      .enumerate()
      .flat_map(|(word, mut bits)| {
        std::iter::from_fn(move || {
          if bits == 0 {
            return None;
          }
          let bit = word * 64 + bits.trailing_zeros() as usize;
          bits &= bits - 1;
          Some(bit)
        })
      })
  }
}
