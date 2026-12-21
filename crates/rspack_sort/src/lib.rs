//! Compact sort algorithms for call sites with known input characteristics.
//!
//! The standard library sort implementations choose between several algorithms
//! at runtime (run detection, merge buffers, pivot sampling and heapsort
//! fallback). Monomorphizing them for many comparator types can add a
//! significant amount of code to the binary. These helpers let call sites
//! pick a smaller algorithm based on what they know about the input.

use std::cmp::Ordering;

const INSERTION_SORT_THRESHOLD: usize = 24;
const INTROSORT_INSERTION_THRESHOLD: usize = 8;

/// Stable insertion sort.
///
/// Best for small slices and slices that are already (or nearly) sorted:
/// sorted input needs one comparison per element and no swaps.
#[inline]
fn sort_small<T: Ord>(slice: &mut [T]) {
  sort_small_by(slice, T::cmp);
}

/// Stable insertion sort with a comparator.
#[inline]
fn sort_small_by<T, F>(slice: &mut [T], mut compare: F)
where
  F: FnMut(&T, &T) -> Ordering,
{
  for i in 1..slice.len() {
    let mut j = i;
    while j > 0 && compare(&slice[j - 1], &slice[j]) == Ordering::Greater {
      slice.swap(j - 1, j);
      j -= 1;
    }
  }
}

/// Stable insertion sort with a key function.
#[inline]
fn sort_small_by_key<T, K, F>(slice: &mut [T], mut key: F)
where
  K: Ord,
  F: FnMut(&T) -> K,
{
  for i in 1..slice.len() {
    let current_key = key(&slice[i]);
    let mut j = i;
    while j > 0 && key(&slice[j - 1]) > current_key {
      slice.swap(j - 1, j);
      j -= 1;
    }
  }
}

/// Unstable in-place sort.
///
/// Uses introsort (median-of-three quicksort with a heapsort fallback) for
/// general inputs. Prefer [`sort_small`] when the input is small or ordered.
fn sort_unstable<T: Ord>(slice: &mut [T]) {
  sort_unstable_by(slice, T::cmp);
}

/// Unstable in-place sort with a comparator.
fn sort_unstable_by<T, F>(slice: &mut [T], mut compare: F)
where
  F: FnMut(&T, &T) -> Ordering,
{
  let len = slice.len();
  if len < 2 {
    return;
  }
  if len <= INTROSORT_INSERTION_THRESHOLD {
    sort_small_by(slice, &mut compare);
    return;
  }
  let (run_len, reversed) = find_existing_run(slice, &mut compare);
  if run_len == len {
    if reversed {
      slice.reverse();
    }
    return;
  }
  let depth = 2 * ((len | 1).ilog2() as usize);
  introsort(slice, &mut compare, depth);
}

/// Unstable in-place sort with a key function.
fn sort_unstable_by_key<T, K, F>(slice: &mut [T], mut key: F)
where
  K: Ord,
  F: FnMut(&T) -> K,
{
  sort_unstable_by(slice, |a, b| key(a).cmp(&key(b)));
}

/// Stable sort.
///
/// Small slices use insertion sort. Larger slices sort an index permutation
/// with [`sort_unstable_by`] and apply it in place, avoiding a merge buffer
/// while preserving the relative order of equal elements.
fn sort<T: Ord>(slice: &mut [T]) {
  sort_by(slice, T::cmp);
}

/// Stable sort with a comparator.
fn sort_by<T, F>(slice: &mut [T], mut compare: F)
where
  F: FnMut(&T, &T) -> Ordering,
{
  if slice.len() <= INSERTION_SORT_THRESHOLD {
    sort_small_by(slice, &mut compare);
    return;
  }

  let (run_len, reversed) = find_existing_run(slice, &mut compare);
  if run_len == slice.len() {
    if reversed {
      slice.reverse();
    }
    return;
  }

  let mut indices: Vec<usize> = (0..slice.len()).collect();
  {
    let compare = &mut compare;
    sort_unstable_by(&mut indices, |&a, &b| {
      compare(&slice[a], &slice[b]).then_with(|| a.cmp(&b))
    });
  }
  apply_permutation(slice, &mut indices);
}

/// Stable sort with a type-erased comparator.
///
/// All call sites share one monomorphization of the standard library sort:
/// indices are sorted by a single non-generic `&dyn Fn(usize, usize)` helper,
/// then the resulting permutation is applied in place.
fn sort_by_dyn<T>(slice: &mut [T], compare: &dyn Fn(&T, &T) -> Ordering) {
  let len = slice.len();
  if len < 2 {
    return;
  }
  if len <= INSERTION_SORT_THRESHOLD {
    sort_small_by(slice, |a, b| compare(a, b));
    return;
  }
  let mut indices = sort_indices_by(len, &|a, b| compare(&slice[a], &slice[b]), true);
  apply_permutation(slice, &mut indices);
}

fn sort_indices_by(
  len: usize,
  compare: &dyn Fn(usize, usize) -> Ordering,
  stable: bool,
) -> Vec<usize> {
  let mut indices: Vec<usize> = (0..len).collect();
  indices.sort_unstable_by(|&a, &b| {
    let ordering = compare(a, b);
    if stable {
      ordering.then_with(|| a.cmp(&b))
    } else {
      ordering
    }
  });
  indices
}

/// Stable sort with a key function.
fn sort_by_key<T, K, F>(slice: &mut [T], mut key: F)
where
  K: Ord,
  F: FnMut(&T) -> K,
{
  sort_by(slice, |a, b| key(a).cmp(&key(b)));
}

/// Stable sort that computes each element's key once.
fn sort_by_cached_key<T, K, F>(slice: &mut [T], mut key: F)
where
  K: Ord,
  F: FnMut(&T) -> K,
{
  let len = slice.len();
  if len < 2 {
    return;
  }

  let keys: Vec<K> = slice.iter().map(&mut key).collect();
  let (ascending, descending) = cached_key_sortedness(&keys);
  if ascending {
    return;
  }
  if descending {
    slice.reverse();
    return;
  }

  let mut indices = sort_indices_by(len, &|a, b| keys[a].cmp(&keys[b]), true);
  apply_permutation(slice, &mut indices);
}

/// Unstable sort that computes each element's key once.
///
/// Unlike [`sort_by_cached_key`], equal keys may be reordered. This avoids the
/// index tie-break during the key sort while still computing each key once.
fn sort_unstable_by_cached_key<T, K, F>(slice: &mut [T], mut key: F)
where
  K: Ord,
  F: FnMut(&T) -> K,
{
  let len = slice.len();
  if len < 2 {
    return;
  }

  let keys: Vec<K> = slice.iter().map(&mut key).collect();
  let (ascending, descending) = cached_key_sortedness(&keys);
  if ascending {
    return;
  }
  if descending {
    slice.reverse();
    return;
  }

  let mut indices = sort_indices_by(len, &|a, b| keys[a].cmp(&keys[b]), false);
  apply_permutation(slice, &mut indices);
}

fn cached_key_sortedness<K: Ord>(keys: &[K]) -> (bool, bool) {
  let mut ascending = true;
  let mut descending = true;
  for window in keys.windows(2) {
    match window[0].cmp(&window[1]) {
      Ordering::Greater => ascending = false,
      Ordering::Less => descending = false,
      Ordering::Equal => descending = false,
    }
  }
  (ascending, descending)
}

fn apply_permutation<T>(slice: &mut [T], indices: &mut [usize]) {
  for start in 0..indices.len() {
    if indices[start] == start {
      continue;
    }
    let first = start;
    let mut current = start;
    loop {
      let next = indices[current];
      indices[current] = current;
      if next == first {
        break;
      }
      slice.swap(current, next);
      current = next;
    }
  }
}

fn find_existing_run<T, F>(slice: &[T], compare: &mut F) -> (usize, bool)
where
  F: FnMut(&T, &T) -> Ordering,
{
  let len = slice.len();
  if len < 2 {
    return (len, false);
  }
  let descending = compare(&slice[1], &slice[0]) == Ordering::Less;
  let mut run_len = 2;
  if descending {
    while run_len < len && compare(&slice[run_len], &slice[run_len - 1]) == Ordering::Less {
      run_len += 1;
    }
  } else {
    while run_len < len && compare(&slice[run_len], &slice[run_len - 1]) != Ordering::Less {
      run_len += 1;
    }
  }
  (run_len, descending)
}

fn median3<T, F>(slice: &[T], a: usize, b: usize, c: usize, compare: &mut F) -> usize
where
  F: FnMut(&T, &T) -> Ordering,
{
  let x = compare(&slice[a], &slice[b]) == Ordering::Less;
  let y = compare(&slice[a], &slice[c]) == Ordering::Less;
  if x == y {
    let z = compare(&slice[b], &slice[c]) == Ordering::Less;
    if z ^ x { c } else { b }
  } else {
    a
  }
}

fn median3_rec<T, F>(
  slice: &[T],
  mut a: usize,
  mut b: usize,
  mut c: usize,
  n: usize,
  compare: &mut F,
) -> usize
where
  F: FnMut(&T, &T) -> Ordering,
{
  if n * 8 >= 64 {
    let n8 = n / 8;
    a = median3_rec(slice, a, a + n8 * 4, a + n8 * 7, n8, compare);
    b = median3_rec(slice, b, b + n8 * 4, b + n8 * 7, n8, compare);
    c = median3_rec(slice, c, c + n8 * 4, c + n8 * 7, n8, compare);
  }
  median3(slice, a, b, c, compare)
}

fn choose_pivot<T, F>(slice: &[T], compare: &mut F) -> usize
where
  F: FnMut(&T, &T) -> Ordering,
{
  let len = slice.len();
  if len < 8 {
    return len / 2;
  }
  let len_div_8 = len / 8;
  let a = 0;
  let b = len_div_8 * 4;
  let c = len_div_8 * 7;
  if len < 64 {
    median3(slice, a, b, c, compare)
  } else {
    median3_rec(slice, a, b, c, len_div_8, compare)
  }
}

fn introsort<T, F>(mut slice: &mut [T], compare: &mut F, mut depth: usize)
where
  F: FnMut(&T, &T) -> Ordering,
{
  loop {
    let len = slice.len();
    if len <= INTROSORT_INSERTION_THRESHOLD {
      sort_small_by(slice, &mut *compare);
      return;
    }
    if depth == 0 {
      heapsort(slice, compare);
      return;
    }
    depth -= 1;

    // Move the sampled pivot to the front.
    let pivot_index = choose_pivot(slice, compare);
    slice.swap(pivot_index, 0);

    // Branchless Lomuto partition: elements < pivot end up in `[0, left)`.
    let (pivot, rest) = slice.split_first_mut().expect("slice is not empty");
    let mut left = 0usize;
    for right in 0..rest.len() {
      let is_less = compare(&rest[right], pivot) == Ordering::Less;
      rest.swap(left, right);
      left += is_less as usize;
    }
    slice.swap(0, left);

    if left == 0 {
      // The pivot is the minimum; skip all equal elements before recursing.
      let (pivot, rest) = slice.split_first_mut().expect("slice is not empty");
      let mut equal = 0usize;
      for right in 0..rest.len() {
        let is_equal = compare(&rest[right], pivot) == Ordering::Equal;
        rest.swap(equal, right);
        equal += is_equal as usize;
      }
      let start = 1 + equal;
      if start >= slice.len() {
        return;
      }
      slice = &mut slice[start..];
      continue;
    }

    let (left_slice, right_with_pivot) = slice.split_at_mut(left);
    let (_, right_slice) = right_with_pivot.split_at_mut(1);
    introsort(left_slice, compare, depth);
    slice = right_slice;
  }
}

fn heapsort<T, F>(slice: &mut [T], compare: &mut F)
where
  F: FnMut(&T, &T) -> Ordering,
{
  let len = slice.len();
  for root in (0..len / 2).rev() {
    sift_down(slice, root, len, compare);
  }
  for end in (1..len).rev() {
    slice.swap(0, end);
    sift_down(slice, 0, end, compare);
  }
}

fn sift_down<T, F>(slice: &mut [T], mut root: usize, end: usize, compare: &mut F)
where
  F: FnMut(&T, &T) -> Ordering,
{
  loop {
    let mut child = root * 2 + 1;
    if child >= end {
      break;
    }
    if child + 1 < end && compare(&slice[child], &slice[child + 1]) == Ordering::Less {
      child += 1;
    }
    if compare(&slice[root], &slice[child]) == Ordering::Less {
      slice.swap(root, child);
      root = child;
    } else {
      break;
    }
  }
}

/// Iterator extension for sorting owned items by a cached key.
pub trait SortOwnedExt: Iterator + Sized {
  /// Collects `(key, item)` pairs, stably sorts them by key, and yields the
  /// items in sorted order. The key is computed once per item.
  fn sort_by_key_owned<K, F>(self, mut key: F) -> impl Iterator<Item = Self::Item>
  where
    K: Ord,
    F: FnMut(&Self::Item) -> K,
  {
    let mut keyed: Vec<(K, Self::Item)> = self
      .map(|item| {
        let key = key(&item);
        (key, item)
      })
      .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, item)| item)
  }
}

impl<I: Iterator> SortOwnedExt for I {}

/// Method-style access to the compact sort algorithms.
///
/// The method names intentionally differ from the standard library names so
/// call sites can switch algorithms explicitly without relying on method
/// resolution order.
pub trait SortExt<T> {
  /// Stable insertion sort; best for small or ordered input.
  fn sort_insertion(&mut self)
  where
    T: Ord;

  /// Stable insertion sort with a comparator.
  fn sort_insertion_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering;

  /// Stable insertion sort with a key function.
  fn sort_insertion_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K;

  /// Unstable introsort.
  fn sort_introsort(&mut self)
  where
    T: Ord;

  /// Unstable introsort with a comparator.
  fn sort_introsort_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering;

  /// Unstable introsort with a key function.
  fn sort_introsort_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K;

  /// Stable sort.
  fn sort_stable(&mut self)
  where
    T: Ord;

  /// Stable sort with a comparator.
  fn sort_stable_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering;

  /// Stable sort with a key function.
  fn sort_stable_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K;

  /// Stable sort with a type-erased comparator.
  ///
  /// All call sites share a single monomorphization of the standard library
  /// sort through the shared dynamic comparator implementation.
  fn sort_by_dyn(&mut self, compare: &dyn Fn(&T, &T) -> Ordering);

  /// Stable sort that computes each key once.
  fn sort_cached_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K;

  /// Unstable sort that computes each key once.
  fn sort_introsort_by_cached_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K;
}

impl<T> SortExt<T> for [T] {
  fn sort_insertion(&mut self)
  where
    T: Ord,
  {
    sort_small(self);
  }

  fn sort_insertion_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering,
  {
    sort_small_by(self, compare);
  }

  fn sort_insertion_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K,
  {
    sort_small_by_key(self, key);
  }

  fn sort_introsort(&mut self)
  where
    T: Ord,
  {
    sort_unstable(self);
  }

  fn sort_introsort_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering,
  {
    sort_unstable_by(self, compare);
  }

  fn sort_introsort_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K,
  {
    sort_unstable_by_key(self, key);
  }

  fn sort_stable(&mut self)
  where
    T: Ord,
  {
    sort(self);
  }

  fn sort_stable_by<F>(&mut self, compare: F)
  where
    F: FnMut(&T, &T) -> Ordering,
  {
    sort_by(self, compare);
  }

  fn sort_stable_by_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K,
  {
    sort_by_key(self, key);
  }

  fn sort_by_dyn(&mut self, compare: &dyn Fn(&T, &T) -> Ordering) {
    sort_by_dyn(self, compare);
  }

  fn sort_cached_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K,
  {
    sort_by_cached_key(self, key);
  }

  fn sort_introsort_by_cached_key<K, F>(&mut self, key: F)
  where
    K: Ord,
    F: FnMut(&T) -> K,
  {
    sort_unstable_by_cached_key(self, key);
  }
}
