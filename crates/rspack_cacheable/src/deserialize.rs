use bytes::Bytes;
use rkyv::{
  Archive, Deserialize, access, api::high::HighValidator, bytecheck::CheckBytes, de::Pool,
  rancor::Strategy, util::AlignedVec,
};

use crate::{
  context::{CacheableContext, ContextGuard},
  error::{Error, Result},
};

pub type Validator<'a> = HighValidator<'a, Error>;
pub type Deserializer = Strategy<Pool, Error>;

/// Transform bytes to struct
///
/// This function implementation refers to rkyv::from_bytes and
/// add custom error and context support
pub fn from_bytes<T, C: CacheableContext>(bytes: &[u8], context: &C) -> Result<T>
where
  T: Archive,
  T::Archived: for<'a> CheckBytes<Validator<'a>> + Deserialize<T, Deserializer>,
{
  let aligned = realign(bytes);
  with_archive::<T, _>(
    aligned.as_deref().unwrap_or(bytes),
    ContextGuard::new(context),
    Deserialize::deserialize,
  )
}

/// Validate an owned entry once and let the caller choose which fields to restore.
pub fn with_owned_archive<T: Archive, R>(
  bytes: impl AsRef<[u8]> + Send + 'static,
  context: &impl CacheableContext,
  restore: impl FnOnce(&T::Archived, &mut Deserializer) -> Result<R>,
) -> Result<R>
where
  T::Archived: for<'a> CheckBytes<Validator<'a>>,
{
  let mut guard = ContextGuard::new(context);
  let aligned = realign(bytes.as_ref());
  // Small values can share a block with unrelated entries.
  if bytes.as_ref().len() <= MIN_SHARED_LEN {
    return with_archive::<T, R>(aligned.as_deref().unwrap_or(bytes.as_ref()), guard, restore);
  }
  // Slices must own the same allocation that rkyv validates, including after realignment.
  let archive = match aligned {
    Some(aligned) => Bytes::from_owner(aligned),
    None => Bytes::from_owner(bytes),
  };
  guard.archive = Some(&archive);
  with_archive::<T, R>(&archive, guard, restore)
}

pub(crate) const MIN_SHARED_LEN: usize = 4096;

fn realign(bytes: &[u8]) -> Option<AlignedVec<16>> {
  if (bytes.as_ptr() as usize).is_multiple_of(16) {
    return None;
  }
  let mut aligned = AlignedVec::new();
  aligned.extend_from_slice(bytes);
  Some(aligned)
}

fn with_archive<T: Archive, R>(
  bytes: &[u8],
  guard: ContextGuard<'_>,
  restore: impl FnOnce(&T::Archived, &mut Deserializer) -> Result<R>,
) -> Result<R>
where
  T::Archived: for<'a> CheckBytes<Validator<'a>>,
{
  let mut deserializer = Pool::default();
  guard.add_to_pooling(&mut deserializer)?;
  restore(
    access::<T::Archived, Error>(bytes)?,
    Strategy::wrap(&mut deserializer),
  )
}
