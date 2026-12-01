use rspack_cacheable::rkyv::{
  Archive, Place, Portable,
  bytecheck::{CheckBytes, StructCheckContext},
  rancor::{Fallible, Source, Trace},
  ser::Writer,
  string::{ArchivedString, StringResolver},
  with::{ArchiveWith, DeserializeWith, SerializeWith},
};
use rspack_resolver::AliasValue;

pub struct AsAliasValue;

pub struct ArchivedAliasValue {
  is_ignore: bool,
  path: ArchivedString,
}

unsafe impl Portable for ArchivedAliasValue {}

impl ArchiveWith<AliasValue> for AsAliasValue {
  type Archived = ArchivedAliasValue;
  type Resolver = StringResolver;

  #[inline]
  fn resolve_with(field: &AliasValue, resolver: Self::Resolver, out: Place<Self::Archived>) {
    let field_ptr = unsafe { &raw mut (*out.ptr()).is_ignore };
    let field_out = unsafe { Place::from_field_unchecked(out, field_ptr) };
    let is_ignore = matches!(field, AliasValue::Ignore);
    is_ignore.resolve((), field_out);
    let path_str = match field {
      AliasValue::Path(path) => path.as_str(),
      AliasValue::Ignore => "",
    };
    let field_ptr = unsafe { &raw mut (*out.ptr()).path };
    let field_out = unsafe { Place::from_field_unchecked(out, field_ptr) };
    ArchivedString::resolve_from_str(path_str, resolver, field_out);
  }
}

impl<S> SerializeWith<AliasValue, S> for AsAliasValue
where
  S: Fallible + Writer + ?Sized,
  S::Error: Source,
{
  #[inline]
  fn serialize_with(field: &AliasValue, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    let path_str = match field {
      AliasValue::Path(path) => path.as_str(),
      AliasValue::Ignore => "",
    };
    ArchivedString::serialize_from_str(path_str, serializer)
  }
}

unsafe impl<C> CheckBytes<C> for ArchivedAliasValue
where
  ArchivedString: CheckBytes<C>,
  C: Fallible + ?Sized,
  C::Error: Trace,
  bool: CheckBytes<C>,
{
  unsafe fn check_bytes(value: *const Self, context: &mut C) -> Result<(), C::Error> {
    unsafe {
      bool::check_bytes(core::ptr::addr_of!((*value).is_ignore), context).map_err(|e| {
        <C::Error as Trace>::trace(
          e,
          StructCheckContext {
            struct_name: "ArchivedAliasValue",
            field_name: "is_ignore",
          },
        )
      })?;
    }
    unsafe {
      ArchivedString::check_bytes(core::ptr::addr_of!((*value).path), context).map_err(|e| {
        <C::Error as Trace>::trace(
          e,
          StructCheckContext {
            struct_name: "ArchivedAliasValue",
            field_name: "path",
          },
        )
      })?;
    }
    Ok(())
  }
}

impl<D> DeserializeWith<ArchivedAliasValue, AliasValue, D> for AsAliasValue
where
  D: Fallible + ?Sized,
{
  fn deserialize_with(
    field: &ArchivedAliasValue,
    _deserializer: &mut D,
  ) -> Result<AliasValue, D::Error> {
    Ok(if field.is_ignore {
      AliasValue::Ignore
    } else {
      AliasValue::Path(field.path.as_str().to_owned())
    })
  }
}
