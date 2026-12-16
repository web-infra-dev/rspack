use std::{borrow::Cow, ptr};

use napi::{
  Env, JsValue,
  bindgen_prelude::{Object, Result, check_status},
  sys::{self, napi_env, napi_property_descriptor, napi_value},
};
use rspack_collections::{Identifier, IdentifierMap};
use rspack_core::{ModuleId, StatsModuleReference};

use super::ModuleSnapshot;

struct ModuleSnapshotEntry<'a> {
  name: Cow<'a, str>,
  id: Option<ModuleId>,
  js_object: Option<napi_value>,
  claimed_for_details: bool,
}

/// Snapshots are shared within a single native Stats call. A reference can
/// create a sparse object, which a later module row may fill in.
pub(super) struct ModuleSnapshotRegistry<'env, 'a> {
  env: &'env Env,
  by_identifier: IdentifierMap<ModuleSnapshotEntry<'a>>,
}

impl<'env, 'a> ModuleSnapshotRegistry<'env, 'a> {
  pub(super) fn new(env: &'env Env) -> Self {
    Self {
      env,
      by_identifier: IdentifierMap::default(),
    }
  }

  fn register(
    &mut self,
    identifier: Identifier,
    describe: impl FnOnce() -> (Cow<'a, str>, Option<ModuleId>),
  ) -> &mut ModuleSnapshotEntry<'a> {
    self.by_identifier.entry(identifier).or_insert_with(|| {
      let (name, id) = describe();
      ModuleSnapshotEntry {
        name,
        id,
        js_object: None,
        claimed_for_details: false,
      }
    })
  }

  pub(super) fn seed(&mut self, modules: Vec<StatsModuleReference<'a>>) {
    for module in modules {
      self.register(module.identifier, || (module.name, module.id));
    }
  }

  pub(super) fn reference(
    &mut self,
    identifier: Identifier,
    describe: impl FnOnce() -> (Cow<'a, str>, Option<ModuleId>),
  ) -> Result<napi_value> {
    let env = self.env;
    Self::materialize(env, identifier, self.register(identifier, describe))
  }

  pub(super) fn get(&mut self, identifier: Identifier) -> Result<napi_value> {
    let snapshot = self
      .by_identifier
      .get_mut(&identifier)
      .ok_or_else(|| napi::Error::from_reason("Missing Stats module snapshot"))?;
    Self::materialize(self.env, identifier, snapshot)
  }

  pub(super) fn for_module(
    &mut self,
    identifier: Option<Identifier>,
    name: Option<Cow<'a, str>>,
    id: Option<ModuleId>,
  ) -> Result<napi_value> {
    let env = self.env;
    let Some(identifier) = identifier else {
      return Ok(Object::new(env)?.raw());
    };
    let snapshot = self.register(identifier, || (name.unwrap_or_default(), id));
    if snapshot.claimed_for_details {
      // Runtime instances and execution-graph modules can have the same
      // identity as an earlier snapshot but distinct details.
      return create_snapshot(env, identifier, snapshot);
    }
    snapshot.claimed_for_details = true;
    Self::materialize(env, identifier, snapshot)
  }

  fn materialize(
    env: &Env,
    identifier: Identifier,
    snapshot: &mut ModuleSnapshotEntry<'a>,
  ) -> Result<napi_value> {
    if let Some(js_object) = snapshot.js_object {
      return Ok(js_object);
    }
    let js_object = create_snapshot(env, identifier, snapshot)?;
    snapshot.js_object = Some(js_object);
    Ok(js_object)
  }
}

fn create_snapshot(
  env: &Env,
  identifier: Identifier,
  snapshot: &ModuleSnapshotEntry<'_>,
) -> Result<napi_value> {
  // Keep the shared object in the enclosing scope and limit temporary property
  // handles to the inner scope.
  let object = Object::new(env)?.raw();
  env.run_in_scope(|| {
    ModuleSnapshot::for_reference(identifier, &snapshot.name, snapshot.id.as_ref())
      .update(env.raw(), object)
  })?;
  Ok(object)
}

pub(super) fn property(name: &std::ffi::CStr, value: napi_value) -> napi_property_descriptor {
  napi_property_descriptor {
    utf8name: name.as_ptr(),
    name: ptr::null_mut(),
    value,
    method: None,
    getter: None,
    setter: None,
    attributes: sys::PropertyAttributes::writable
      | sys::PropertyAttributes::enumerable
      | sys::PropertyAttributes::configurable,
    data: ptr::null_mut(),
  }
}

pub(super) fn define_properties(
  env: napi_env,
  object: napi_value,
  properties: &[napi_property_descriptor],
) -> Result<()> {
  check_status!(unsafe {
    sys::napi_define_properties(env, object, properties.len(), properties.as_ptr())
  })
}

pub(super) fn set_property(
  env: napi_env,
  object: napi_value,
  name: &std::ffi::CStr,
  value: napi_value,
) -> Result<()> {
  check_status!(unsafe { sys::napi_set_named_property(env, object, name.as_ptr(), value) })
}
