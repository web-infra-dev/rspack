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
