use std::sync::Arc;

use futures::future::BoxFuture;
use napi_derive::napi;
use rspack_core::{CompilerId, ModuleRef};
use rspack_hash::{HashDigest, HashFunction};
use rspack_ids::{
  CompactHashedChunkIdsPluginOptions, CompactHashedModuleIdsPluginOptions,
  DeterministicModuleIdsPluginOptions, HashedModuleIdsPluginOptions, ModuleFilterFn,
  OccurrenceChunkIdsPluginOptions, SyncModuleIdsPluginMode, SyncModuleIdsPluginOptions,
};

use crate::{
  compiler_scoped_tsfn::CompilerScopedTsFnHandle as ThreadsafeFunction,
  module::{ModuleObject, ModuleScopeGuard},
};

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawOccurrenceChunkIdsPluginOptions {
  pub prioritise_initial: Option<bool>,
}

impl From<RawOccurrenceChunkIdsPluginOptions> for OccurrenceChunkIdsPluginOptions {
  fn from(value: RawOccurrenceChunkIdsPluginOptions) -> Self {
    Self {
      prioritise_initial: value.prioritise_initial.unwrap_or_default(),
    }
  }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawHashedModuleIdsPluginOptions {
  pub context: Option<String>,
  pub hash_function: Option<String>,
  pub hash_digest: Option<String>,
  pub hash_digest_length: Option<u32>,
}

impl From<RawHashedModuleIdsPluginOptions> for HashedModuleIdsPluginOptions {
  fn from(value: RawHashedModuleIdsPluginOptions) -> Self {
    let defaults = HashedModuleIdsPluginOptions::default();
    Self {
      context: value.context,
      hash_function: value
        .hash_function
        .map_or(defaults.hash_function, |s| HashFunction::from(s.as_str())),
      hash_digest: value
        .hash_digest
        .map_or(defaults.hash_digest, |s| HashDigest::from(s.as_str())),
      hash_digest_length: value
        .hash_digest_length
        .map_or(defaults.hash_digest_length, |n| n as usize),
    }
  }
}

type RawModuleFilter = ThreadsafeFunction<ModuleObject, Option<bool>>;

fn into_module_filter(test: RawModuleFilter) -> ModuleFilterFn {
  Arc::new(
    move |compiler_id: CompilerId,
          module: &ModuleRef|
          -> BoxFuture<'_, rspack_error::Result<bool>> {
      let test = test.clone();
      let scope_guard = ModuleScopeGuard::new();
      let module = ModuleObject::with_scoped_ref(module, compiler_id, scope_guard.gate());
      Box::pin(async move {
        let _scope_guard = scope_guard;
        Ok(test.call_with_sync(module).await?.unwrap_or(false))
      })
    },
  )
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawCompactHashedModuleIdsPluginOptions {
  pub min_length: Option<u32>,
  pub salt: Option<u32>,
}

impl From<RawCompactHashedModuleIdsPluginOptions> for CompactHashedModuleIdsPluginOptions {
  fn from(value: RawCompactHashedModuleIdsPluginOptions) -> Self {
    Self {
      min_length: value.min_length.map(|n| n as usize),
      salt: value.salt,
    }
  }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawCompactHashedChunkIdsPluginOptions {
  pub min_length: Option<u32>,
  pub salt: Option<u32>,
}

impl From<RawCompactHashedChunkIdsPluginOptions> for CompactHashedChunkIdsPluginOptions {
  fn from(value: RawCompactHashedChunkIdsPluginOptions) -> Self {
    Self {
      min_length: value.min_length.map(|n| n as usize),
      salt: value.salt,
    }
  }
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawDeterministicChunkIdsPluginOptions {
  pub salt: Option<u32>,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawDeterministicModuleIdsPluginOptions {
  pub context: Option<String>,
  #[napi(ts_type = "(module: Module) => boolean")]
  pub test: Option<RawModuleFilter>,
  pub max_length: Option<u32>,
  pub salt: Option<u32>,
  pub fixed_length: Option<bool>,
  pub fail_on_conflict: Option<bool>,
}

impl From<RawDeterministicModuleIdsPluginOptions> for DeterministicModuleIdsPluginOptions {
  fn from(value: RawDeterministicModuleIdsPluginOptions) -> Self {
    Self {
      context: value.context,
      test: value.test.map(into_module_filter),
      max_length: value.max_length.map(|n| n as usize),
      salt: value.salt.map(|n| n as usize),
      fixed_length: value.fixed_length,
      fail_on_conflict: value.fail_on_conflict,
    }
  }
}

#[derive(Debug)]
#[napi(string_enum)]
pub enum RawSyncModuleIdsPluginMode {
  #[napi(value = "read")]
  Read,
  #[napi(value = "create")]
  Create,
  #[napi(value = "merge")]
  Merge,
  #[napi(value = "update")]
  Update,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawSyncModuleIdsPluginOptions {
  pub path: String,
  pub context: Option<String>,
  #[napi(ts_type = "(module: Module) => boolean")]
  pub test: Option<RawModuleFilter>,
  #[napi(ts_type = "'read' | 'create' | 'merge' | 'update'")]
  pub mode: Option<RawSyncModuleIdsPluginMode>,
}

impl From<RawSyncModuleIdsPluginOptions> for SyncModuleIdsPluginOptions {
  fn from(value: RawSyncModuleIdsPluginOptions) -> Self {
    let mode = match value.mode {
      Some(RawSyncModuleIdsPluginMode::Read) => SyncModuleIdsPluginMode::Read,
      Some(RawSyncModuleIdsPluginMode::Create) => SyncModuleIdsPluginMode::Create,
      Some(RawSyncModuleIdsPluginMode::Merge) | None => SyncModuleIdsPluginMode::Merge,
      Some(RawSyncModuleIdsPluginMode::Update) => SyncModuleIdsPluginMode::Update,
    };
    Self {
      path: value.path,
      context: value.context,
      test: value.test.map(into_module_filter),
      mode,
    }
  }
}
