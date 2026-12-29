pub(crate) use napi_rs::bindgen_prelude::*;

// napi-derive emits Property::new().with_utf8_name(literal).unwrap() followed
// by attributes and a callback. Keep only the literal and flags until we can
// build the full descriptor in one call, without copying it at every site.
pub(crate) struct Property;

impl Property {
  pub(crate) fn new() -> Self {
    Self
  }

  pub(crate) fn with_utf8_name(self, name: &'static str) -> PropertyName {
    PropertyName(name)
  }
}

pub(crate) struct PropertyName(&'static str);

impl PropertyName {
  // The generated unwrap requests a panic on an invalid name. Defer the
  // actual check to napi's with_utf8_name when attaching the first callback.
  pub(crate) fn unwrap(self) -> NamedProperty {
    NamedProperty {
      name: self.0,
      attributes: PropertyAttributes::default(),
    }
  }
}

pub(crate) struct NamedProperty {
  name: &'static str,
  attributes: PropertyAttributes,
}

macro_rules! property_callback {
  ($method:ident) => {
    pub(crate) fn $method(self, callback: napi_rs::Callback) -> napi_rs::Property {
      // Pass the fields separately so the caller need not spill the builder.
      #[inline(never)]
      fn build(
        name: &str,
        attributes: PropertyAttributes,
        callback: napi_rs::Callback,
      ) -> napi_rs::Property {
        napi_rs::Property::new()
          .with_utf8_name(name)
          .expect("N-API property names must not contain a NUL byte")
          .with_property_attributes(attributes)
          .$method(callback)
      }

      build(self.name, self.attributes, callback)
    }
  };
}

impl NamedProperty {
  pub(crate) fn with_property_attributes(mut self, attributes: PropertyAttributes) -> Self {
    self.attributes = attributes;
    self
  }

  // Return napi's Property so subsequent setters and accessor data use its API.
  property_callback!(with_method);
  property_callback!(with_getter);
  property_callback!(with_setter);
  property_callback!(with_ctor);
}

// napi-derive's gen_raw_field_getter always follows get_named_property_raw
// immediately with one of the two conversions below. Pass the lookup to that
// conversion so each field only needs one Result check in the generated code.
pub(crate) struct FieldLookup {
  object: napi_rs::sys::napi_value,
  key: *const std::ffi::c_char,
}

#[inline(always)]
pub(crate) fn get_named_property_raw(
  _env: napi_rs::sys::napi_env,
  object: napi_rs::sys::napi_value,
  key: *const std::ffi::c_char,
) -> napi_rs::Result<FieldLookup> {
  Ok(FieldLookup { object, key })
}

macro_rules! read_field {
  ($name:ident, $result:ty) => {
    #[inline(never)]
    pub(crate) unsafe fn $name<T: FromNapiValue>(
      env: napi_rs::sys::napi_env,
      lookup: FieldLookup,
      struct_name: &str,
      field: &str,
    ) -> napi_rs::Result<$result> {
      // SAFETY: The generated call uses the same env, live object and static
      // NUL-terminated key. No other JS operation intervenes before this read.
      unsafe {
        let raw = napi_rs::bindgen_prelude::get_named_property_raw(env, lookup.object, lookup.key)?;
        napi_rs::bindgen_prelude::$name::<T>(env, raw, struct_name, field)
      }
    }
  };
}

read_field!(from_raw_optional_field, Option<T>);
read_field!(from_raw_required_field, T);

// Keep the scope lookup and its error path together with registration. Each
// generated class callback otherwise repeats the lookup before the same call.
#[inline(never)]
pub(crate) unsafe fn register_native_borrow_with_value<T>(
  env: napi_rs::sys::napi_env,
  object: napi_rs::sys::napi_value,
  value: *mut T,
  mutable: bool,
) -> napi_rs::Result<()> {
  // SAFETY: Forward the original callback's object and unwrapped pointer with
  // the exact same borrow mode while the generated borrow scope is active.
  unsafe {
    napi_rs::bindgen_prelude::register_native_borrow_with_value(env, object, value, mutable)
  }
}
