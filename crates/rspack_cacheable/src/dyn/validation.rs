use std::any::TypeId;

use rkyv::{
  bytecheck::CheckBytes,
  ptr_meta::{self, DynMetadata, Pointee},
};
use rustc_hash::FxHashMap as HashMap;

use super::{DynEntry, VTablePtr};
use crate::{Error, Result, Validator};

pub(super) type CheckBytesDyn = unsafe fn(*const u8, &mut Validator<'_>) -> Result<()>;

/// # Safety
///
/// Run T::check_bytes
pub unsafe fn default_check_bytes_dyn<T>(
  bytes: *const u8,
  context: &mut Validator<'_>,
) -> Result<()>
where
  T: for<'a> CheckBytes<Validator<'a>>,
{
  unsafe { T::check_bytes(bytes.cast(), context) }
}

pub struct CheckBytesEntry {
  vtable: VTablePtr,
  trait_type_id: fn() -> TypeId,
  check_bytes_dyn: CheckBytesDyn,
}

impl CheckBytesEntry {
  /// # Safety
  ///
  /// `vtable` must be the vtable for the concrete archived type validated by `check_bytes_dyn`
  /// when cast to `T`.
  #[doc(hidden)]
  pub const unsafe fn new<T: ?Sized + 'static>(
    vtable: DynMetadata<T>,
    check_bytes_dyn: CheckBytesDyn,
  ) -> Self {
    Self {
      vtable: VTablePtr::new(vtable),
      trait_type_id: TypeId::of::<T>,
      check_bytes_dyn,
    }
  }
}

inventory::collect!(CheckBytesEntry);

pub static CHECK_BYTES_REGISTRY: std::sync::LazyLock<HashMap<(VTablePtr, TypeId), CheckBytesDyn>> =
  std::sync::LazyLock::new(|| {
    let mut result = HashMap::default();
    let mut register = |vtable, trait_type_id, check_bytes_dyn| {
      let old_value = result.insert((vtable, trait_type_id), check_bytes_dyn);
      if old_value.is_some() {
        panic!(
          "vtable conflict, a trait implementation was likely added twice (but it's possible there was a hash collision)"
        )
      }
    };
    for entry in inventory::iter::<DynEntry> {
      if let Some(check_bytes_dyn) = entry.check_bytes_dyn {
        register(entry.vtable, (entry.trait_type_id)(), check_bytes_dyn);
      }
    }
    // Manual implementations can submit their validator separately.
    for entry in inventory::iter::<CheckBytesEntry> {
      register(entry.vtable, (entry.trait_type_id)(), entry.check_bytes_dyn);
    }
    result.shrink_to_fit();
    result
  });

/// # Safety
///
/// `value` must be a valid pointer to the archived concrete type identified by its vtable when
/// that vtable is registered in `CHECK_BYTES_REGISTRY`.
#[doc(hidden)]
#[inline]
pub unsafe fn check_bytes_dyn<T>(
  value: *const T,
  context: &mut Validator<'_>,
  unregistered: DynMetadata<T>,
  mismatched: DynMetadata<T>,
) -> Result<()>
where
  T: Pointee<Metadata = DynMetadata<T>> + ?Sized + 'static,
{
  let vtable = VTablePtr::new(ptr_meta::metadata(value));
  if let Some(check_bytes_dyn) = CHECK_BYTES_REGISTRY.get(&(vtable, TypeId::of::<T>())) {
    unsafe { check_bytes_dyn(value.cast(), context) }
  } else if vtable == VTablePtr::new(unregistered) {
    Err(Error::MessageError(
      "attempted to get vtable for an unregistered impl",
    ))
  } else if vtable == VTablePtr::new(mismatched) {
    Err(Error::MessageError(
      "mismatched trait object type for cacheable_dyn metadata",
    ))
  } else {
    Err(Error::DynCheckBytesNotRegister)
  }
}
