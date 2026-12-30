use std::any::TypeId;

use rkyv::ptr_meta::DynMetadata;

/// Type-erased metadata paired with the exact archived trait it belongs to.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct VTablePtr {
  metadata: DynMetadata<()>,
  trait_id: TypeId,
}

impl std::hash::Hash for VTablePtr {
  #[inline]
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    // Hash only the vtable address. Equality still checks the trait ID.
    self.metadata.hash(state);
  }
}

impl VTablePtr {
  pub const fn new<T: ?Sized + 'static>(metadata: DynMetadata<T>) -> Self {
    Self {
      // SAFETY: Erasing the marker preserves the vtable. Only try_cast can recover it.
      metadata: unsafe { core::mem::transmute::<DynMetadata<T>, DynMetadata<()>>(metadata) },
      trait_id: TypeId::of::<T>(),
    }
  }

  #[inline]
  pub(super) fn try_cast<T: ?Sized + 'static>(self) -> Option<DynMetadata<T>> {
    if self.trait_id != TypeId::of::<T>() {
      return None;
    }
    // SAFETY: The private fields were constructed together for this exact T.
    Some(unsafe { core::mem::transmute::<DynMetadata<()>, DynMetadata<T>>(self.metadata) })
  }
}
