use core::marker::PhantomData;
use std::{
  any::TypeId,
  hash::{Hash, Hasher},
};

use inventory;
use rkyv::{
  Archived, Portable, SerializeUnsized,
  bytecheck::{CheckBytes, StructCheckContext},
  ptr_meta::{DynMetadata, Pointee},
  rancor::{Fallible, Trace},
  traits::NoUndef,
};

pub mod validation;
mod vtable_ptr;

use rustc_hash::FxHashMap;
pub use vtable_ptr::VTablePtr;

use crate::{Deserializer, Result, Serializer};

/// A trait object that can be archived.
pub trait SerializeDyn {
  /// Writes the value to the serializer and returns the position it was written to.
  fn serialize_dyn(&self, serializer: &mut Serializer) -> Result<usize>;
}

impl<T> SerializeDyn for T
where
  T: for<'a> SerializeUnsized<Serializer<'a>>,
{
  fn serialize_dyn(&self, serializer: &mut Serializer) -> Result<usize> {
    self.serialize_unsized(serializer)
  }
}

/// A trait object that can be deserialized.
///
/// See [`SerializeDyn`] for more information.
pub trait DeserializeDyn<T: Pointee + ?Sized> {
  /// Deserializes this value into the given out pointer.
  fn deserialize_dyn(&self, deserializer: &mut Deserializer, out: *mut T) -> Result<()>;

  /// Returns the pointer metadata for the deserialized form of this type.
  fn deserialized_pointer_metadata(&self) -> DynMetadata<T>;
}

/// The archived version of `DynMetadata`.
#[repr(transparent)]
pub struct ArchivedDynMetadata<T: ?Sized> {
  dyn_id: Archived<u64>,
  phantom: PhantomData<T>,
}

impl<T: ?Sized> Default for ArchivedDynMetadata<T> {
  fn default() -> Self {
    Self {
      dyn_id: Archived::<u64>::from_native(0),
      phantom: PhantomData::default(),
    }
  }
}
impl<T: ?Sized> Hash for ArchivedDynMetadata<T> {
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    Hash::hash(&self.dyn_id, state);
  }
}
impl<T: ?Sized> PartialEq for ArchivedDynMetadata<T> {
  #[inline]
  fn eq(&self, other: &ArchivedDynMetadata<T>) -> bool {
    self.dyn_id == other.dyn_id
  }
}
impl<T: ?Sized> Eq for ArchivedDynMetadata<T> {}
#[allow(clippy::non_canonical_partial_ord_impl)]
impl<T: ?Sized> PartialOrd for ArchivedDynMetadata<T> {
  #[inline]
  fn partial_cmp(&self, other: &ArchivedDynMetadata<T>) -> Option<::core::cmp::Ordering> {
    Some(self.dyn_id.cmp(&other.dyn_id))
  }
}
impl<T: ?Sized> Ord for ArchivedDynMetadata<T> {
  #[inline]
  fn cmp(&self, other: &ArchivedDynMetadata<T>) -> ::core::cmp::Ordering {
    self.dyn_id.cmp(&other.dyn_id)
  }
}
impl<T: ?Sized> Clone for ArchivedDynMetadata<T> {
  fn clone(&self) -> ArchivedDynMetadata<T> {
    *self
  }
}
impl<T: ?Sized> Copy for ArchivedDynMetadata<T> {}
impl<T: ?Sized> Unpin for ArchivedDynMetadata<T> {}
unsafe impl<T: ?Sized> Sync for ArchivedDynMetadata<T> {}
unsafe impl<T: ?Sized> Send for ArchivedDynMetadata<T> {}
unsafe impl<T: ?Sized> NoUndef for ArchivedDynMetadata<T> {}
unsafe impl<T: ?Sized> Portable for ArchivedDynMetadata<T> {}
unsafe impl<T: ?Sized, C> CheckBytes<C> for ArchivedDynMetadata<T>
where
  C: Fallible + ?Sized,
  C::Error: Trace,
  Archived<u64>: CheckBytes<C>,
  PhantomData<T>: CheckBytes<C>,
{
  unsafe fn check_bytes(
    value: *const Self,
    context: &mut C,
  ) -> ::core::result::Result<(), C::Error> {
    unsafe {
      Archived::<u64>::check_bytes(&raw const (*value).dyn_id, context).map_err(|e| {
        C::Error::trace(
          e,
          StructCheckContext {
            struct_name: "ArchivedDynMetadata",
            field_name: "dyn_id",
          },
        )
      })?;
    }
    unsafe {
      PhantomData::<T>::check_bytes(&raw const (*value).phantom, context).map_err(|e| {
        C::Error::trace(
          e,
          StructCheckContext {
            struct_name: "ArchivedDynMetadata",
            field_name: "phantom",
          },
        )
      })?;
    }
    Ok(())
  }
}

#[derive(Clone, Copy)]
enum LookupMetadataError {
  Unregistered,
  MismatchedTrait,
}

#[doc(hidden)]
#[repr(C)]
pub struct UnregisteredDyn;

unsafe impl Portable for UnregisteredDyn {}

impl<T: Pointee + ?Sized> DeserializeDyn<T> for UnregisteredDyn {
  #[cold]
  #[inline(never)]
  fn deserialize_dyn(&self, _deserializer: &mut Deserializer, _out: *mut T) -> Result<()> {
    panic!("attempted to get vtable for an unregistered impl")
  }

  #[cold]
  #[inline(never)]
  fn deserialized_pointer_metadata(&self) -> DynMetadata<T> {
    panic!("attempted to get vtable for an unregistered impl")
  }
}

#[doc(hidden)]
#[repr(C)]
pub struct MismatchedDyn;

unsafe impl Portable for MismatchedDyn {}

impl<T: Pointee + ?Sized> DeserializeDyn<T> for MismatchedDyn {
  #[cold]
  #[inline(never)]
  fn deserialize_dyn(&self, _deserializer: &mut Deserializer, _out: *mut T) -> Result<()> {
    panic!("mismatched trait object type for cacheable_dyn metadata")
  }

  #[cold]
  #[inline(never)]
  fn deserialized_pointer_metadata(&self) -> DynMetadata<T> {
    panic!("mismatched trait object type for cacheable_dyn metadata")
  }
}

impl<T: ?Sized> ArchivedDynMetadata<T> {
  pub fn new(dyn_id: u64) -> Self {
    Self {
      dyn_id: Archived::<u64>::from_native(dyn_id),
      phantom: PhantomData,
    }
  }

  #[inline]
  fn try_lookup_metadata(&self) -> core::result::Result<DynMetadata<T>, LookupMetadataError>
  where
    T: 'static,
  {
    let Some(entry) = DYN_REGISTRY.get(&self.dyn_id.to_native()) else {
      return Err(LookupMetadataError::Unregistered);
    };
    if entry.trait_type_id != TypeId::of::<T>() {
      return Err(LookupMetadataError::MismatchedTrait);
    }
    // SAFETY: `DynEntry::new` pairs `vtable` with `TypeId::of::<T>()` for the exact same `T`,
    // and we just verified `entry.trait_type_id == TypeId::of::<T>()`.
    Ok(unsafe { entry.vtable.cast() })
  }

  /// Resolves pointer metadata or returns a sentinel vtable so non-null pointer verification
  /// reports an error via `check_bytes_dyn` without looking up `DYN_REGISTRY` twice or
  /// rejecting niched `None` values whose `RelPtr` metadata is `0`.
  #[doc(hidden)]
  #[inline]
  pub fn lookup_metadata_or(
    &self,
    unregistered: DynMetadata<T>,
    mismatched: DynMetadata<T>,
  ) -> DynMetadata<T>
  where
    T: 'static,
  {
    match self.try_lookup_metadata() {
      Ok(metadata) => metadata,
      Err(LookupMetadataError::Unregistered) => unregistered,
      Err(LookupMetadataError::MismatchedTrait) => mismatched,
    }
  }

  /// Returns the pointer metadata for the trait object this metadata refers to.
  #[inline]
  pub fn lookup_metadata(&self) -> DynMetadata<T>
  where
    T: 'static,
  {
    match self.try_lookup_metadata() {
      Ok(metadata) => metadata,
      Err(LookupMetadataError::Unregistered) => {
        panic!("attempted to get vtable for an unregistered impl")
      }
      Err(LookupMetadataError::MismatchedTrait) => {
        panic!("mismatched trait object type for cacheable_dyn metadata")
      }
    }
  }
}

struct RegisteredDyn {
  vtable: VTablePtr,
  trait_type_id: TypeId,
}

pub struct DynEntry {
  dyn_id: u64,
  vtable: VTablePtr,
  trait_type_id: fn() -> TypeId,
  check_bytes_dyn: Option<validation::CheckBytesDyn>,
}

impl DynEntry {
  pub const fn new<T: ?Sized + 'static>(dyn_id: u64, vtable: DynMetadata<T>) -> Self {
    Self {
      dyn_id,
      vtable: VTablePtr::new(vtable),
      trait_type_id: TypeId::of::<T>,
      check_bytes_dyn: None,
    }
  }

  /// Register the validator with the same vtable in a single inventory entry.
  ///
  /// # Safety
  ///
  /// `check_bytes_dyn` must validate the concrete archived type whose vtable was passed to
  /// `DynEntry::new`.
  #[doc(hidden)]
  pub const unsafe fn with_check_bytes(
    mut self,
    check_bytes_dyn: validation::CheckBytesDyn,
  ) -> Self {
    self.check_bytes_dyn = Some(check_bytes_dyn);
    self
  }
}

inventory::collect!(DynEntry);

static DYN_REGISTRY: std::sync::LazyLock<FxHashMap<u64, RegisteredDyn>> =
  std::sync::LazyLock::new(|| {
    let mut result = FxHashMap::default();
    for entry in inventory::iter::<DynEntry> {
      let old_value = result.insert(
        entry.dyn_id,
        RegisteredDyn {
          vtable: entry.vtable,
          trait_type_id: (entry.trait_type_id)(),
        },
      );
      if old_value.is_some() {
        panic!("cacheable_dyn init global REGISTRY error, duplicate implementation.")
      }
    }
    result.shrink_to_fit();
    result
  });
