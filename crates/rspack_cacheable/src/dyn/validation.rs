use rkyv::bytecheck::CheckBytes;
use rustc_hash::FxHashMap as HashMap;

use super::{DynEntry, VTablePtr};
use crate::{Result, Validator};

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
  check_bytes_dyn: CheckBytesDyn,
}

impl CheckBytesEntry {
  #[doc(hidden)]
  pub const fn new(vtable: VTablePtr, check_bytes_dyn: CheckBytesDyn) -> Self {
    Self {
      vtable,
      check_bytes_dyn,
    }
  }
}

inventory::collect!(CheckBytesEntry);

pub static CHECK_BYTES_REGISTRY: std::sync::LazyLock<HashMap<VTablePtr, CheckBytesDyn>> =
  std::sync::LazyLock::new(|| {
    let mut result = HashMap::default();
    let mut register = |vtable, check_bytes_dyn| {
      let old_value = result.insert(vtable, check_bytes_dyn);
      if old_value.is_some() {
        panic!(
          "vtable conflict, a trait implementation was likely added twice (but it's possible there was a hash collision)"
        )
      }
    };
    for entry in inventory::iter::<DynEntry> {
      if let Some(check_bytes_dyn) = entry.check_bytes_dyn {
        register(entry.vtable, check_bytes_dyn);
      }
    }
    // Manual implementations can submit their validator separately.
    for entry in inventory::iter::<CheckBytesEntry> {
      register(entry.vtable, entry.check_bytes_dyn);
    }
    result.shrink_to_fit();
    result
  });
