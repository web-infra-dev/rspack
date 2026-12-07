use std::{ffi::OsStr, path::PathBuf};

use rkyv::{
  Place,
  rancor::Fallible,
  ser::{Allocator, Writer},
  vec::{ArchivedVec, VecResolver},
  with::{ArchiveWith, DeserializeWith, SerializeWith},
};

use super::AsPreset;

impl ArchiveWith<PathBuf> for AsPreset {
  type Archived = ArchivedVec<u8>;
  type Resolver = VecResolver;

  #[inline]
  fn resolve_with(field: &PathBuf, resolver: Self::Resolver, out: Place<Self::Archived>) {
    ArchivedVec::resolve_from_len(field.as_os_str().as_encoded_bytes().len(), resolver, out);
  }
}

impl<S> SerializeWith<PathBuf, S> for AsPreset
where
  S: ?Sized + Fallible + Allocator + Writer,
{
  #[inline]
  fn serialize_with(field: &PathBuf, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    ArchivedVec::serialize_from_slice(field.as_os_str().as_encoded_bytes(), serializer)
  }
}

impl<D> DeserializeWith<ArchivedVec<u8>, PathBuf, D> for AsPreset
where
  D: ?Sized + Fallible,
{
  #[inline]
  fn deserialize_with(field: &ArchivedVec<u8>, _: &mut D) -> Result<PathBuf, D::Error> {
    // SAFETY: Bytes were produced from `OsStr::as_encoded_bytes` on a compatible host platform.
    let os_str = unsafe { OsStr::from_encoded_bytes_unchecked(field.as_slice()) };
    Ok(PathBuf::from(os_str))
  }
}
