use std::{cmp::Ordering, ptr};

use napi::{
  bindgen_prelude::{Result, ToNapiValue, check_status},
  sys::{self, napi_env, napi_value},
};
use rspack_core::SourceType;
use rspack_util::ryu_js;

use super::snapshots::define_properties;

pub struct JsStatsSizes(pub(super) Vec<(SourceType, f64)>);

pub(super) fn compare_module_sizes(
  &(a, a_size): &(SourceType, f64),
  &(b, b_size): &(SourceType, f64),
) -> Ordering {
  let a_type = a.as_str();
  let b_type = b.as_str();
  let separator = *b",";
  // Keep the comma from StatsFactory's original [sourceType, size] sort key.
  // For distinct types without commas, their names and separators determine the order.
  if a_type != b_type && !a_type.contains(',') && !b_type.contains(',') {
    return b_type
      .bytes()
      .chain(separator)
      .cmp(a_type.bytes().chain(separator));
  }

  let mut a_number = ryu_js::Buffer::new();
  let mut b_number = ryu_js::Buffer::new();
  b_type
    .bytes()
    .chain(separator)
    .chain(b_number.format(b_size).bytes())
    .cmp(
      a_type
        .bytes()
        .chain(separator)
        .chain(a_number.format(a_size).bytes()),
    )
    // Preserve ascending source type order when the combined keys match.
    .then_with(|| a_type.cmp(b_type))
}

fn size_property(
  env: napi_env,
  (source_type, size): &(SourceType, f64),
) -> Result<sys::napi_property_descriptor> {
  // The property name and value are valid in the scope converting this stats record.
  let name = unsafe { ToNapiValue::to_napi_value(env, source_type.as_str()) }?;
  let value = unsafe { ToNapiValue::to_napi_value(env, *size) }?;
  Ok(sys::napi_property_descriptor {
    utf8name: ptr::null(),
    name,
    method: None,
    getter: None,
    setter: None,
    value,
    attributes: sys::PropertyAttributes::writable
      | sys::PropertyAttributes::enumerable
      | sys::PropertyAttributes::configurable,
    data: ptr::null_mut(),
  })
}

impl ToNapiValue for JsStatsSizes {
  unsafe fn to_napi_value(env: napi_env, sizes: Self) -> Result<napi_value> {
    let mut object = ptr::null_mut();
    check_status!(unsafe { sys::napi_create_object(env, &mut object) })?;
    match sizes.0.as_slice() {
      [] => {}
      [entry] => {
        let property = size_property(env, entry)?;
        define_properties(env, object, &[property])?;
      }
      entries => {
        let properties = entries
          .iter()
          .map(|entry| size_property(env, entry))
          .collect::<Result<Vec<_>>>()?;
        define_properties(env, object, &properties)?;
      }
    }
    Ok(object)
  }
}
