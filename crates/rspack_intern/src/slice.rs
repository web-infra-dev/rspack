//! Interning of a header plus a slice, in a single allocation.
//!
//! Ported from rust-analyzer (MIT OR Apache-2.0):
//! <https://github.com/rust-lang/rust-analyzer/blob/baabc5825f3f6640e99fe32887bbeced640f825e/crates/intern/src/intern_slice.rs>
//!
//! Upstream supports GC mode only, so this is the non-GC variant: a value is removed from the
//! map once its last handle is dropped.
//!
//! [`InternedSlice`] is essentially an interned `(Header, Box<[Item]>)`, except that there is one
//! allocation rather than two and the handle is a thin pointer. Interning takes the items by
//! reference, so a value that is already interned costs no allocation at all.

use std::{
  fmt::{self, Debug},
  hash::{Hash, Hasher},
  sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
  },
};

use dashmap::{DashMap, SharedValue};
use rustc_hash::FxBuildHasher;
use triomphe::ThinArc;

type InternMap<T> = DashMap<
  ThinArc<SliceHeader<<T as SliceInternable>::Header>, <T as SliceInternable>::Item>,
  (),
  FxBuildHasher,
>;

struct SliceHeader<H> {
  value: H,
  /// User handles, excluding the map's reference and handles whose drop body
  /// has run but whose ThinArc field has not yet been released.
  handles: AtomicUsize,
}

impl<H: PartialEq> PartialEq for SliceHeader<H> {
  fn eq(&self, other: &Self) -> bool {
    self.value == other.value
  }
}

impl<H: Eq> Eq for SliceHeader<H> {}

impl<H: Hash> Hash for SliceHeader<H> {
  fn hash<S: Hasher>(&self, state: &mut S) {
    self.value.hash(state);
  }
}

pub struct InternedSlice<T: SliceInternable> {
  arc: ThinArc<SliceHeader<T::Header>, T::Item>,
}

// Avoid reflecting ThinArc's private layout: the pinned nightly emits duplicate
// drop symbols for that field. Traverse the live allocation through its API.
#[cfg(allocative)]
impl<T: SliceInternable> rspack_allocative::Allocative for InternedSlice<T>
where
  T::Header: rspack_allocative::Visit,
  T::Item: rspack_allocative::Visit,
{
  fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
    use std::{alloc::Layout, mem::size_of};

    use rspack_allocative::Key;

    let mut visitor = visitor.enter_self(self);
    if let Some(mut shared) = visitor.enter_shared(
      Key::new("ptr"),
      size_of::<*const ()>(),
      self.arc.heap_ptr().cast(),
    ) {
      // triomphe::ArcInner is repr(C): refcount followed by the DST data.
      let layout = Layout::new::<AtomicUsize>()
        .extend(Layout::for_value(&*self.arc))
        .expect("a live interned slice must have a valid allocation layout")
        .0
        .pad_to_align();
      let mut allocation = shared.enter(Key::new("ThinArcInner"), layout.size());
      allocation.visit_field(Key::new("header"), self.header());
      allocation.visit_slice(self.items());
      allocation.exit();
      shared.exit();
    }
    visitor.exit();
  }
}

impl<T: SliceInternable> InternedSlice<T> {
  pub fn new(header: T::Header, items: &[T::Item]) -> Self {
    let storage = T::storage().get();
    let hash = T::hash(&header, items);
    let shard = &storage.shards()[storage.determine_shard(hash as usize)];

    // Values are usually interned already, and rspack interns from many rayon threads at once,
    // so look first under a shared lock to keep them from serializing on the shard. A concurrent
    // `drop_slow` cannot remove the entry while we hold this lock, and if it removed the entry
    // before we took it we simply miss and fall through to the write lock below.
    {
      let shard = shard.read();
      if let Some(bucket) = shard.find(hash, |(other, _)| T::eq(&other.slice, items)) {
        // SAFETY: We just found this bucket and still hold the shard lock.
        return Self::from_arc(unsafe { bucket.as_ref().0.clone() });
      }
    }

    let mut shard = shard.write();
    // Atomically look up the value again and insert it if it is still missing, so that two
    // threads interning the same value cannot both insert it.
    let bucket = match shard.find_or_find_insert_slot(
      hash,
      |(other, _)| T::eq(&other.slice, items),
      |(other, _)| T::hash(&other.header.header.value, &other.slice),
    ) {
      Ok(bucket) => bucket,
      // SAFETY: The slot came from `find_or_find_insert_slot()`, and the table wasn't modified since then.
      Err(insert_slot) => unsafe {
        shard.insert_in_slot(
          hash,
          insert_slot,
          (
            ThinArc::from_header_and_slice(
              SliceHeader {
                value: header,
                handles: AtomicUsize::new(0),
              },
              items,
            ),
            SharedValue::new(()),
          ),
        )
      },
    };
    // SAFETY: We just retrieved/inserted this bucket.
    Self::from_arc(unsafe { bucket.as_ref().0.clone() })
  }

  /// Count an interned handle while holding the shard lock. Cloning an existing
  /// handle needs no lock because the source keeps the value registered.
  #[inline]
  fn from_arc(arc: ThinArc<SliceHeader<T::Header>, T::Item>) -> Self {
    arc.header.header.handles.fetch_add(1, Ordering::Relaxed);
    Self { arc }
  }

  #[inline]
  pub fn header(&self) -> &T::Header {
    &self.arc.header.header.value
  }

  #[inline]
  pub fn items(&self) -> &[T::Item] {
    &self.arc.slice
  }

  #[cold]
  fn drop_slow(&mut self) {
    let storage = T::storage().get();
    let hash = T::hash(self.header(), self.items());
    let mut shard = storage.shards()[storage.determine_shard(hash as usize)].write();

    if self.arc.header.header.handles.load(Ordering::Acquire) != 0 {
      // Another thread has interned another copy.
      return;
    }

    // Identify the entry by address: it is this very allocation, so there is no need to run the
    // item comparison again.
    let this = self.arc.as_ptr();
    shard.remove_entry(hash, |(other, _)| other.as_ptr() == this);

    // Shrink the backing storage if the shard is less than 50% occupied.
    if shard.len() * 2 < shard.capacity() {
      let len = shard.len();
      shard.shrink_to(len, |(other, _)| {
        T::hash(&other.header.header.value, &other.slice)
      });
    }
  }
}

impl<T: SliceInternable> Drop for InternedSlice<T> {
  // Share the handle decrement across path cleanup sites.
  #[inline(never)]
  fn drop(&mut self) {
    // Elect exactly one final handle even when several Drop bodies run before
    // any of their ThinArc fields are released. Sampling strong_count here can
    // miss the last handle and leave the map's reference alive indefinitely.
    if self
      .arc
      .header
      .header
      .handles
      .fetch_sub(1, Ordering::AcqRel)
      == 1
    {
      self.drop_slow();
    }
  }
}

/// Compares interned values using pointer equality.
impl<T: SliceInternable> PartialEq for InternedSlice<T> {
  #[inline]
  fn eq(&self, other: &Self) -> bool {
    self.arc.as_ptr() == other.arc.as_ptr()
  }
}

impl<T: SliceInternable> Eq for InternedSlice<T> {}

impl<T: SliceInternable> Hash for InternedSlice<T> {
  /// `write_u64` rather than `write_usize`: `ustr::IdentityHasher` only keeps 8-byte writes, and
  /// `write_usize` is 4 bytes on wasm32, which would hash every value to the same bucket.
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    state.write_u64(self.arc.as_ptr().addr() as u64)
  }
}

impl<T: SliceInternable> Clone for InternedSlice<T> {
  #[inline]
  fn clone(&self) -> Self {
    Self::from_arc(self.arc.clone())
  }
}

impl<T> Debug for InternedSlice<T>
where
  T: SliceInternable,
  T::Header: Debug,
  T::Item: Debug,
{
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("InternedSlice")
      .field("header", self.header())
      .field("items", &self.items())
      .finish()
  }
}

pub struct InternSliceStorage<T: SliceInternable> {
  map: OnceLock<InternMap<T>>,
}

#[allow(
  clippy::new_without_default,
  reason = "this a const fn, so it can't be default yet. See <https://github.com/rust-lang/rust/issues/63065>"
)]
impl<T: SliceInternable> InternSliceStorage<T> {
  pub const fn new() -> Self {
    Self {
      map: OnceLock::new(),
    }
  }

  fn get(&self) -> &InternMap<T> {
    self
      .map
      .get_or_init(|| DashMap::with_capacity_and_hasher(1024, FxBuildHasher))
  }

  /// How many distinct values are currently interned.
  pub fn len(&self) -> usize {
    self.get().len()
  }

  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }
}

pub trait SliceInternable: Sized + Send + Sync + 'static {
  type Header: Eq + Hash + Send + Sync;
  type Item: Copy + Eq + Hash + Send + Sync;

  /// The hash the value is bucketed by. Implementors whose header already caches a hash of the
  /// items can return it directly, which makes interning free of re-hashing.
  fn hash(header: &Self::Header, items: &[Self::Item]) -> u64;

  /// Whether two entries are the same value. Only the items take part, so the header must be a
  /// pure function of them — otherwise interning would keep whichever header arrived first.
  fn eq(a: &[Self::Item], b: &[Self::Item]) -> bool;

  fn storage() -> &'static InternSliceStorage<Self>;
}
