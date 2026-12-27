pub(crate) use napi_rs::bindgen_prelude::*;

// The generated Property::new().with_utf8_name(name) otherwise initializes
// and copies a full descriptor at each registration site. Defer construction
// to one function and return the original napi type for all further setters.
pub(crate) struct Property;

impl Property {
  pub(crate) fn new() -> Self {
    Self
  }

  #[inline(never)]
  pub(crate) fn with_utf8_name(self, name: &str) -> napi_rs::Result<napi_rs::Property> {
    napi_rs::Property::new().with_utf8_name(name)
  }
}
