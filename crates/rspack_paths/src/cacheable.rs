use std::ptr;

use rspack_cacheable::{
  ContextGuard, Error, Result, RootedPath, cacheable,
  rkyv::{
    Deserialize, Place, SerializeUnsized,
    de::Pooling,
    rancor::Fallible,
    rc::{ArchivedRc, Flavor, RcResolver},
    ser::{Allocator, Sharing, Writer, sharing::SharingState},
    with::{ArchiveWith, DeserializeWith, SerializeWith},
  },
};

use crate::{InternedPath, Utf8Path};

#[cacheable(hashable)]
pub enum InternedPathData {
  External(Vec<u8>),
  Rooted(RootedPath),
}

/// Shares rooted or external path bytes within an archive.
pub struct AsInternedPath;

pub type ArchivedInternedPath = ArchivedRc<ArchivedInternedPathData, AsInternedPath>;

impl Flavor for AsInternedPath {
  const ALLOW_CYCLES: bool = false;
}

impl ArchiveWith<InternedPath> for AsInternedPath {
  type Archived = ArchivedInternedPath;
  type Resolver = RcResolver;

  #[inline]
  fn resolve_with(_field: &InternedPath, resolver: Self::Resolver, out: Place<Self::Archived>) {
    // The payload is sized, so only the resolver's position is needed.
    ArchivedRc::resolve_from_ref(&InternedPathData::External(Vec::new()), resolver, out);
  }
}

impl<S> SerializeWith<InternedPath, S> for AsInternedPath
where
  S: Fallible<Error = Error> + Writer + Allocator + Sharing<Error> + ?Sized,
{
  #[inline]
  fn serialize_with(field: &InternedPath, serializer: &mut S) -> Result<Self::Resolver> {
    // The interned header provides a stable sharing key, including for empty paths.
    let address = ptr::from_ref(field.0.header()).addr();
    let pos = match serializer.start_sharing(address) {
      SharingState::Started => {
        let data = {
          let guard = ContextGuard::sharing_guard(serializer)?;
          if let Some(roots) = guard.project_roots() {
            let path = Utf8Path::from_path(field.as_path()).ok_or(Error::MessageError(
              "non-UTF-8 path cannot be serialized in portable cache mode",
            ))?;
            if path.is_absolute()
              && let Some(rooted) = roots.re_root(path)
            {
              InternedPathData::Rooted(rooted)
            } else {
              InternedPathData::External(path.as_str().as_bytes().to_vec())
            }
          } else {
            // InternedPath stores the complete slice from OsStr::as_encoded_bytes().
            InternedPathData::External(field.0.items().to_vec())
          }
        };
        let pos = data.serialize_unsized(serializer)?;
        serializer.finish_sharing(address, pos)?;
        pos
      }
      SharingState::Finished(pos) => pos,
      SharingState::Pending => {
        return Err(Error::MessageError("cyclic shared interned path"));
      }
    };
    Ok(RcResolver::from_pos(pos))
  }
}

impl<D> DeserializeWith<ArchivedInternedPath, InternedPath, D> for AsInternedPath
where
  D: Fallible<Error = Error> + Pooling<Error> + ?Sized,
{
  #[inline]
  fn deserialize_with(field: &ArchivedInternedPath, deserializer: &mut D) -> Result<InternedPath> {
    match field.get() {
      ArchivedInternedPathData::External(bytes) => {
        let guard = ContextGuard::pooling_guard(deserializer)?;
        if guard.project_roots().is_some() {
          let external = std::str::from_utf8(bytes.as_slice())
            .map_err(|_| Error::MessageError("invalid UTF-8 path in portable cache"))?;
          Ok(InternedPath::from(external))
        } else {
          Ok(InternedPath::from_bytes(bytes.as_slice()))
        }
      }
      ArchivedInternedPathData::Rooted(rooted) => {
        let rooted: RootedPath = Deserialize::deserialize(rooted, deserializer)?;
        let guard = ContextGuard::pooling_guard(deserializer)?;
        let roots = guard.project_roots().ok_or(Error::NoContext)?;
        let resolved = roots.resolve(&rooted)?;
        Ok(InternedPath::from(resolved))
      }
    }
  }
}
