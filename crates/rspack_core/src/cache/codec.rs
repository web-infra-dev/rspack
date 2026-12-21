use rspack_cacheable::{
  __private::rkyv::{Archive, Deserialize, Serialize, bytecheck::CheckBytes},
  Deserializer, Serializer, Validator, from_bytes, to_bytes,
};
use rspack_error::Result;

pub(super) fn encode<T>(data: &T) -> Result<Vec<u8>>
where
  T: for<'a> Serialize<Serializer<'a>>,
{
  to_bytes(data, &()).map_err(rspack_error::Error::from_error)
}

pub(super) fn decode<T>(bytes: &[u8]) -> Result<T>
where
  T: Archive,
  T::Archived: for<'a> CheckBytes<Validator<'a>> + Deserialize<T, Deserializer>,
{
  from_bytes(bytes, &()).map_err(rspack_error::Error::from_error)
}
