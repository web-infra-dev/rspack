use std::{borrow::Cow, ptr};

use napi::{
  Env, JsValue,
  bindgen_prelude::{Object, Result, check_status},
  sys::{self, napi_env, napi_property_descriptor, napi_value},
};
use rspack_collections::{Identifier, IdentifierMap};
use rspack_core::{ChunkGraph, Compilation, ModuleId};

use super::{ModuleSnapshot, reason_data::ReasonOrigin};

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
  compilation: &'a Compilation,
  by_identifier: IdentifierMap<ModuleSnapshotEntry<'a>>,
}

impl<'env, 'a> ModuleSnapshotRegistry<'env, 'a> {
  pub(super) fn new(env: &'env Env, compilation: &'a Compilation) -> Self {
    Self {
      env,
      compilation,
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

  pub(super) fn seed(&mut self, origins: &[ReasonOrigin]) {
    let compilation = self.compilation;
    for origin in origins {
      self.register(origin.identifier, || {
        // A resolved origin inherits the original module's display name.
        describe(
          compilation,
          origin.identifier,
          origin.name_from,
          origin.executed,
          true,
        )
      });
    }
  }

  pub(super) fn module_reference(
    &mut self,
    identifier: Identifier,
    executed: bool,
    include_id: bool,
  ) -> Result<napi_value> {
    let compilation = self.compilation;
    let env = self.env;
    let snapshot = self.register(identifier, || {
      describe(
        compilation,
        identifier,
        Some(identifier),
        executed,
        include_id,
      )
    });
    Self::materialize(env, identifier, snapshot)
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

fn describe(
  compilation: &Compilation,
  identifier: Identifier,
  name_from: Option<Identifier>,
  executed: bool,
  include_id: bool,
) -> (Cow<'_, str>, Option<ModuleId>) {
  let graph = if executed {
    compilation
      .module_executor
      .as_ref()
      .and_then(|executor| executor.make_artifact.try_read())
  } else {
    compilation.build_module_graph_artifact.try_read()
  }
  .map(|build| build.get_module_graph());
  let Some(graph) = graph else {
    return Default::default();
  };
  let module = name_from.and_then(|id| graph.module_by_identifier(&id));
  let name = module.map_or_default(|m| m.readable_identifier(&compilation.options.context));
  let id = if executed || !include_id {
    None
  } else {
    // A resolved reason can take its name from a different module.
    let target = if name_from == Some(identifier) {
      module
    } else {
      graph.module_by_identifier(&identifier)
    };
    target.and_then(|_| {
      compilation
        .module_ids_artifact
        .try_read()
        .and_then(|ids| ChunkGraph::get_module_id(ids, identifier))
        .cloned()
    })
  };
  (name, id)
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
