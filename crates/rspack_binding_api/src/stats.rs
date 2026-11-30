use std::{
  borrow::Cow,
  cell::RefCell,
  collections::HashMap as StdHashMap,
  hash::{BuildHasher, Hash},
  ptr,
  sync::Arc,
  thread::LocalKey,
};

use napi::{
  Env,
  bindgen_prelude::{Array, FromNapiValue, Function, JsObjectValue, Object, check_status},
  sys::{self, napi_env, napi_ref, napi_value},
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierMap};
use rspack_core::{
  EntrypointsStatsOption, ExtendedStatsOptions, ModuleType, Stats, StatsChunk, StatsModule,
  StatsReasonFormat, StatsUsedExports,
  rspack_sources::{RawBufferSource, Source, SourceValue},
};
use rspack_error::Severity;
use rspack_intern::Atom;
use rspack_napi::napi::{
  Either,
  bindgen_prelude::{Buffer, Result, SharedReference, ToNapiValue},
};
use rspack_util::numeric_id_value;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  chunk_graph::{JsModuleId, to_js_module_id},
  compilation::JsCompilation,
  error::{RspackError, RspackResultToNapiResultExt},
  identifier::JsIdentifier,
  logging::JsLog,
};

// Converted values shared by every module that points at the same module, for the duration of
// one `to_json` call. The conversion runs inside short-lived handle scopes (see `ScopedArray`),
// so the cache keeps references rather than handles; `release_cached_values` drops them.
thread_local! {
  static MODULE_DESCRIPTOR_REFS: RefCell<IdentifierMap<napi_ref>> = Default::default();
  static MODULE_COMMON_ATTRIBUTES_REFS: RefCell<HashMap<ModuleCacheKey, napi_ref>> = Default::default();
}

unsafe fn to_cached_napi_value<K: Eq + Hash + 'static, S: BuildHasher + 'static, T: ToNapiValue>(
  env: napi_env,
  cache: &'static LocalKey<RefCell<StdHashMap<K, napi_ref, S>>>,
  key: K,
  val: T,
) -> Result<napi_value> {
  let mut value = ptr::null_mut();
  if let Some(reference) = cache.with(|refs| refs.borrow().get(&key).copied()) {
    check_status!(unsafe { sys::napi_get_reference_value(env, reference, &mut value) })?;
    return Ok(value);
  }
  value = unsafe { ToNapiValue::to_napi_value(env, val)? };
  let mut reference = ptr::null_mut();
  check_status!(unsafe { sys::napi_create_reference(env, value, 1, &mut reference) })?;
  cache.with(|refs| refs.borrow_mut().insert(key, reference));
  Ok(value)
}

fn release_cached_refs<K: 'static, S: 'static>(
  env: napi_env,
  cache: &'static LocalKey<RefCell<StdHashMap<K, napi_ref, S>>>,
) -> Result<()> {
  let references = cache.with(|refs| {
    refs
      .borrow_mut()
      .drain()
      .map(|(_, r)| r)
      .collect::<Vec<_>>()
  });
  for reference in references {
    check_status!(unsafe { sys::napi_delete_reference(env, reference) })?;
  }
  Ok(())
}

mod packed_reasons;
use packed_reasons::{JsStatsReasonTable, PackedReasons, ReasonRequests};

fn release_cached_values(env: napi_env) -> Result<()> {
  release_cached_refs(env, &MODULE_DESCRIPTOR_REFS)?;
  release_cached_refs(env, &MODULE_COMMON_ATTRIBUTES_REFS)
}

/// Converts into a JS array, opening a handle scope per element so the handles created while
/// converting one element are released before the next one. Without it a whole stats tree is
/// built in the scope of the `to_json` call: tens of millions of handles stay alive until it
/// returns, and every scavenge in between walks all of them.
pub struct ScopedArray<T>(Vec<T>);

impl<T: ToNapiValue> ToNapiValue for ScopedArray<T> {
  unsafe fn to_napi_value(env: napi_env, val: Self) -> Result<napi_value> {
    let mut array = ptr::null_mut();
    check_status!(unsafe { sys::napi_create_array_with_length(env, val.0.len(), &mut array) })?;
    for (index, item) in val.0.into_iter().enumerate() {
      let mut scope = ptr::null_mut();
      check_status!(unsafe { sys::napi_open_handle_scope(env, &mut scope) })?;
      let result = unsafe { ToNapiValue::to_napi_value(env, item) }.and_then(|value| {
        check_status!(unsafe { sys::napi_set_element(env, array, index as u32, value) })
      });
      check_status!(unsafe { sys::napi_close_handle_scope(env, scope) })?;
      result?;
    }
    Ok(array)
  }
}

pub struct CowStrWrapper<'a>(Cow<'a, str>);

impl<'a> CowStrWrapper<'a> {
  pub fn new(s: Cow<'a, str>) -> Self {
    Self(s)
  }
}

impl<'a> ToNapiValue for CowStrWrapper<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe { ToNapiValue::to_napi_value(env, val.0.as_ref()) }
  }
}

pub struct StringSliceWrapper<'a>(&'a [String]);

impl<'a> StringSliceWrapper<'a> {
  pub fn new(slice: &'a [String]) -> Self {
    Self(slice)
  }
}

impl<'a> ToNapiValue for StringSliceWrapper<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe {
      let env_wrapper = Env::from_raw(env);
      let mut array = env_wrapper.create_array(val.0.len() as u32)?;
      for (i, item) in val.0.iter().enumerate() {
        let s = env_wrapper.create_string(item)?;
        array.set(i as u32, s)?;
      }
      ToNapiValue::to_napi_value(env, array)
    }
  }
}

pub struct AtomWrapper(Atom);

impl AtomWrapper {
  pub fn new(atom: Atom) -> Self {
    Self(atom)
  }
}

impl ToNapiValue for AtomWrapper {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe { ToNapiValue::to_napi_value(env, val.0.as_str()) }
  }
}

pub struct AtomVecWrapper(Vec<Atom>);

impl AtomVecWrapper {
  pub fn new(atom_vec: Vec<Atom>) -> Self {
    Self(atom_vec)
  }
}

impl ToNapiValue for AtomVecWrapper {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe {
      let env_wrapper = Env::from_raw(env);
      let mut array = env_wrapper.create_array(val.0.len() as u32)?;
      for (i, item) in val.0.iter().enumerate() {
        let s = env_wrapper.create_string(item.as_str())?;
        array.set(i as u32, s)?;
      }
      ToNapiValue::to_napi_value(env, array)
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsModuleDescriptor<'a> {
  #[napi(ts_type = "string")]
  pub identifier: JsIdentifier,
  #[napi(ts_type = "string")]
  pub name: CowStrWrapper<'a>,
  #[napi(ts_type = "string | number | null")]
  pub id: Option<JsModuleId>,
}

pub struct JsModuleDescriptorWrapper<'a>(JsModuleDescriptor<'a>);

impl<'a> JsModuleDescriptorWrapper<'a> {
  pub fn raw(&self) -> &JsModuleDescriptor<'_> {
    &self.0
  }
}

impl<'a> ToNapiValue for JsModuleDescriptorWrapper<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    let id = val.0.identifier.raw();
    unsafe { to_cached_napi_value(env, &MODULE_DESCRIPTOR_REFS, id, val.0) }
  }
}

impl<'a> From<JsModuleDescriptor<'a>> for JsModuleDescriptorWrapper<'a> {
  fn from(value: JsModuleDescriptor<'a>) -> Self {
    Self(value)
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsError<'a> {
  pub name: Option<String>,
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  pub message: String,
  pub chunk_name: Option<&'a str>,
  pub code: Option<String>,
  pub chunk_entry: Option<bool>,
  pub chunk_initial: Option<bool>,
  pub loc: Option<String>,
  pub file: Option<&'a str>,
  pub chunk_id: Option<&'a str>,
  pub details: Option<String>,
  pub stack: Option<String>,
  pub module_trace: Vec<JsStatsModuleTrace<'a>>,
}

impl<'a> From<rspack_core::StatsError<'a>> for JsStatsError<'a> {
  fn from(stats: rspack_core::StatsError<'a>) -> Self {
    Self {
      name: stats.name,
      module_descriptor: stats.module_identifier.map(|identifier| {
        JsModuleDescriptor {
          identifier: identifier.into(),
          name: CowStrWrapper::new(stats.module_name.unwrap_or_default()),
          id: stats.module_id.map(|s| to_js_module_id(&s)),
        }
        .into()
      }),
      message: stats.message,
      code: stats.code,
      loc: stats.loc,
      file: stats.file.map(|f| f.as_str()),
      chunk_name: stats.chunk_name,
      chunk_entry: stats.chunk_entry,
      chunk_initial: stats.chunk_initial,
      chunk_id: stats.chunk_id,
      details: stats.details,
      stack: stats.stack,
      module_trace: stats
        .module_trace
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>(),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTrace<'a> {
  pub origin: JsStatsModuleTraceModule<'a>,
  pub module: JsStatsModuleTraceModule<'a>,
  pub dependencies: Vec<JsStatsModuleTraceDependency>,
}

impl<'a> From<rspack_core::StatsModuleTrace<'a>> for JsStatsModuleTrace<'a> {
  fn from(stats: rspack_core::StatsModuleTrace<'a>) -> Self {
    Self {
      origin: stats.origin.into(),
      module: stats.module.into(),
      dependencies: stats.dependencies.into_iter().map(Into::into).collect(),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTraceModule<'a> {
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: JsModuleDescriptorWrapper<'a>,
}

impl<'a> From<rspack_core::StatsErrorModuleTraceModule<'a>> for JsStatsModuleTraceModule<'a> {
  fn from(stats: rspack_core::StatsErrorModuleTraceModule<'a>) -> Self {
    Self {
      module_descriptor: JsModuleDescriptor {
        identifier: stats.identifier.into(),
        name: CowStrWrapper::new(stats.name),
        id: stats.id.map(|s| to_js_module_id(&s)),
      }
      .into(),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTraceDependency {
  pub loc: String,
}

impl From<rspack_core::StatsErrorModuleTraceDependency> for JsStatsModuleTraceDependency {
  fn from(stats: rspack_core::StatsErrorModuleTraceDependency) -> Self {
    Self { loc: stats.loc }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAsset<'a> {
  pub r#type: &'a str,
  pub name: &'a str,
  pub info: JsStatsAssetInfo<'a>,
  pub size: f64,
  pub emitted: bool,
  pub chunk_names: Vec<&'a str>,
  pub chunk_id_hints: Vec<&'a str>,
  #[napi(ts_type = "Array<string | number | undefined | null>")]
  pub chunks: Vec<Option<JsStatsChunkId<'a>>>,
  pub auxiliary_chunk_names: Vec<&'a str>,
  pub auxiliary_chunk_id_hints: Vec<&'a str>,
  #[napi(ts_type = "Array<string | number | undefined | null>")]
  pub auxiliary_chunks: Vec<Option<JsStatsChunkId<'a>>>,
}

impl<'a> From<rspack_core::StatsAsset<'a>> for JsStatsAsset<'a> {
  fn from(stats: rspack_core::StatsAsset<'a>) -> Self {
    Self {
      r#type: stats.r#type,
      name: stats.name,
      size: stats.size,
      chunks: to_js_nullable_stats_chunk_ids(stats.chunks),
      chunk_names: stats.chunk_names,
      info: stats.info.into(),
      emitted: stats.emitted,
      chunk_id_hints: stats.chunk_id_hints,
      auxiliary_chunk_id_hints: stats.auxiliary_chunk_id_hints,
      auxiliary_chunks: to_js_nullable_stats_chunk_ids(stats.auxiliary_chunks),
      auxiliary_chunk_names: stats.auxiliary_chunk_names,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetInfo<'a> {
  pub minimized: Option<bool>,
  pub development: Option<bool>,
  pub hot_module_replacement: Option<bool>,
  pub source_filename: Option<&'a str>,
  pub copied: Option<bool>,
  pub immutable: Option<bool>,
  pub javascript_module: Option<bool>,
  pub chunkhash: Vec<&'a str>,
  pub contenthash: Vec<&'a str>,
  pub fullhash: Vec<&'a str>,
  pub related: Vec<JsStatsAssetInfoRelated<'a>>,
  pub is_over_size_limit: Option<bool>,
}

impl<'a> From<rspack_core::StatsAssetInfo<'a>> for JsStatsAssetInfo<'a> {
  fn from(stats: rspack_core::StatsAssetInfo<'a>) -> Self {
    Self {
      minimized: stats.minimized,
      development: stats.development,
      hot_module_replacement: stats.hot_module_replacement,
      source_filename: stats.source_filename,
      copied: stats.copied,
      immutable: stats.immutable,
      javascript_module: stats.javascript_module,
      chunkhash: stats.chunk_hash,
      contenthash: stats.content_hash,
      fullhash: stats.full_hash,
      related: stats
        .related
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>(),
      is_over_size_limit: stats.is_over_size_limit,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetInfoRelated<'a> {
  pub name: &'a str,
  pub value: Vec<&'a str>,
}

impl<'a> From<rspack_core::StatsAssetInfoRelated<'a>> for JsStatsAssetInfoRelated<'a> {
  fn from(stats: rspack_core::StatsAssetInfoRelated<'a>) -> Self {
    Self {
      name: stats.name,
      value: stats.value,
    }
  }
}

type JsStatsModuleSource<'a> = Either<CowStrWrapper<'a>, Buffer>;
type JsStatsUsedExports = Either<AtomWrapper, AtomVecWrapper>;
type JsStatsChunkId<'a> = Either<&'a str, u32>;
type JsStatsOwnedChunkId = Either<String, u32>;

fn to_js_stats_chunk_id(id: &str) -> JsStatsChunkId<'_> {
  if let Some(id) = numeric_id_value(id) {
    Either::B(id)
  } else {
    Either::A(id)
  }
}

fn to_js_stats_chunk_ids(ids: Vec<&str>) -> Vec<JsStatsChunkId<'_>> {
  ids.into_iter().map(to_js_stats_chunk_id).collect()
}

fn to_js_optional_stats_chunk_ids(ids: Option<Vec<&str>>) -> Option<Vec<JsStatsChunkId<'_>>> {
  ids.map(to_js_stats_chunk_ids)
}

fn to_js_nullable_stats_chunk_ids(ids: Vec<Option<&str>>) -> Vec<Option<JsStatsChunkId<'_>>> {
  ids
    .into_iter()
    .map(|id| id.map(to_js_stats_chunk_id))
    .collect()
}

fn to_js_owned_stats_chunk_id(id: String) -> JsStatsOwnedChunkId {
  if let Some(number) = numeric_id_value(&id) {
    Either::B(number)
  } else {
    Either::A(id)
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleCommonAttributes<'a> {
  pub r#type: &'static str,
  pub module_type: &'static str,
  #[napi(ts_type = "string")]
  pub layer: Option<CowStrWrapper<'a>>,
  pub size: f64,
  pub sizes: Vec<JsStatsSize>,
  pub built: bool,
  pub code_generated: bool,
  pub build_time_executed: bool,
  pub cached: bool,

  // module$visible
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  pub name_for_condition: Option<String>,
  pub pre_order_index: Option<u32>,
  pub post_order_index: Option<u32>,
  pub cacheable: Option<bool>,
  pub optional: Option<bool>,
  pub orphan: Option<bool>,
  pub failed: Option<bool>,
  pub errors: Option<u32>,
  pub warnings: Option<u32>,

  // ids
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub chunks: Option<Vec<JsStatsChunkId<'a>>>,

  // moduleAssets
  pub assets: Option<Vec<String>>,

  // reasons
  pub reasons: Option<Vec<JsStatsModuleReason<'a>>>,

  // providedExports
  #[napi(ts_type = "Array<string>")]
  pub provided_exports: Option<AtomVecWrapper>,

  // optimizationBailout
  #[napi(ts_type = "Array<string>")]
  pub optimization_bailout: Option<Vec<CowStrWrapper<'a>>>,

  // depth
  pub depth: Option<u32>,

  // source
  #[napi(ts_type = "string | Buffer")]
  pub source: Option<Either<CowStrWrapper<'a>, Buffer>>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct ModuleCacheKey {
  identifier: Identifier,
  reason_scope: ReasonScope,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum ReasonScope {
  Shared,
  Compilation,
  Runtime(usize),
  Executed,
}

impl ModuleCacheKey {
  fn from_stats(
    module: &StatsModule<'_>,
    runtime_index: Option<usize>,
    packed: bool,
  ) -> Option<Self> {
    // Runtime module instances may have different sizes and chunks for one identifier.
    if module.module_type == ModuleType::Runtime {
      return None;
    }
    let identifier = module.identifier?;
    let reason_scope = if module.build_time_executed && (module.reasons.is_some() || packed) {
      // Build-time modules have their own module graph.
      ReasonScope::Executed
    } else if module.reasons_depend_on_runtime {
      runtime_index.map_or(ReasonScope::Compilation, ReasonScope::Runtime)
    } else {
      ReasonScope::Shared
    };
    Some(Self {
      identifier,
      reason_scope,
    })
  }
}

pub struct JsStatsModuleCommonAttributesWrapper<'a> {
  attributes: JsStatsModuleCommonAttributes<'a>,
  cache_key: Option<ModuleCacheKey>,
  reason_descriptors: Option<Box<[JsModuleDescriptorWrapper<'a>]>>,
}

impl<'a> ToNapiValue for JsStatsModuleCommonAttributesWrapper<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe {
      let attributes = match val.cache_key {
        Some(key) => to_cached_napi_value(env, &MODULE_COMMON_ATTRIBUTES_REFS, key, val.attributes),
        None => ToNapiValue::to_napi_value(env, val.attributes),
      }?;
      // A reason can be the first occurrence of a module descriptor. Preserve
      // the legacy cache population order without allocating the reason object.
      if let Some(descriptors) = val.reason_descriptors {
        for descriptor in descriptors.into_vec() {
          let id = descriptor.raw().identifier.raw();
          if !MODULE_DESCRIPTOR_REFS.with(|refs| refs.borrow().contains_key(&id)) {
            ToNapiValue::to_napi_value(env, descriptor)?;
          }
        }
      }
      Ok(attributes)
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModule<'a> {
  #[napi(ts_type = "JsStatsModuleCommonAttributes")]
  pub common_attributes: JsStatsModuleCommonAttributesWrapper<'a>,
  pub reason_view_id: Option<u32>,
  pub dependent: Option<bool>,
  #[napi(ts_type = "JsModuleDescriptor")]
  pub issuer_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  pub issuer_path: Option<Vec<JsStatsModuleIssuer<'a>>>,
  #[napi(ts_type = "string | Array<string>")]
  pub used_exports: Option<Either<AtomWrapper, AtomVecWrapper>>,
  #[napi(ts_type = "Array<JsStatsModule>")]
  pub modules: Option<ScopedArray<JsStatsModule<'a>>>,
}

fn convert_modules<'a>(
  modules: Vec<StatsModule<'a>>,
  reason_requests: &mut Option<ReasonRequests>,
  runtime_index: Option<usize>,
) -> Result<ScopedArray<JsStatsModule<'a>>> {
  modules
    .into_iter()
    .map(|module| JsStatsModule::from_stats(module, reason_requests, runtime_index))
    .collect::<Result<Vec<_>>>()
    .map(ScopedArray)
}

impl<'a> JsStatsModule<'a> {
  fn from_stats(
    stats: StatsModule<'a>,
    reason_requests: &mut Option<ReasonRequests>,
    runtime_index: Option<usize>,
  ) -> Result<Self> {
    let cache_key = ModuleCacheKey::from_stats(&stats, runtime_index, reason_requests.is_some());
    let reason_view_id = reason_requests
      .as_mut()
      .map(|reasons| reasons.view(&stats, runtime_index));
    let source = stats.source.map(|source| match source.source() {
      SourceValue::String(string) => JsStatsModuleSource::A(CowStrWrapper::new(string)),
      SourceValue::Buffer(bytes) => JsStatsModuleSource::B(Buffer::from(bytes.to_vec())),
    });

    let mut sizes = stats
      .sizes
      .into_iter()
      .map(|s| JsStatsSize {
        source_type: s.source_type.to_string(),
        size: s.size,
      })
      .collect::<Vec<_>>();
    sizes.sort_by(|a, b| a.source_type.cmp(&b.source_type));
    let modules = stats
      .modules
      .map(|modules| convert_modules(modules, reason_requests, runtime_index))
      .transpose()?;

    let reasons = match stats.reasons {
      Some(reasons) => {
        let js_reasons = reasons
          .into_iter()
          .map(JsStatsModuleReason::from)
          .collect::<Vec<_>>();
        Some(js_reasons)
      }
      None => None,
    };

    let module_descriptor: Option<JsModuleDescriptorWrapper> = stats.identifier.map(|identifier| {
      JsModuleDescriptor {
        identifier: identifier.into(),
        name: CowStrWrapper::new(stats.name.unwrap_or_default()),
        id: stats.id.map(|s| to_js_module_id(&s)),
      }
      .into()
    });

    let attributes = JsStatsModuleCommonAttributes {
      r#type: stats.r#type,
      module_type: stats.module_type.as_str(),
      layer: stats.layer.map(CowStrWrapper::new),
      size: stats.size,
      sizes,
      built: stats.built,
      code_generated: stats.code_generated,
      build_time_executed: stats.build_time_executed,
      module_descriptor,
      depth: stats.depth.map(|d| d as u32),
      chunks: to_js_optional_stats_chunk_ids(stats.chunks),
      name_for_condition: stats.name_for_condition,
      reasons,
      assets: stats.assets,
      source,
      orphan: stats.orphan,
      provided_exports: stats.provided_exports.map(AtomVecWrapper::new),
      optimization_bailout: stats
        .optimization_bailout
        .map(|v| v.into_iter().map(CowStrWrapper::new).collect()),
      pre_order_index: stats.pre_order_index,
      post_order_index: stats.post_order_index,
      cached: stats.cached,
      cacheable: stats.cacheable,
      optional: stats.optional,
      failed: stats.failed,
      errors: stats.errors,
      warnings: stats.warnings,
    };

    let issuer_descriptor: Option<JsModuleDescriptorWrapper<'a>> = stats.issuer.map(|identifier| {
      JsModuleDescriptor {
        identifier: identifier.into(),
        name: CowStrWrapper::new(stats.issuer_name.unwrap_or_default()),
        id: stats.issuer_id.map(|s| to_js_module_id(&s)),
      }
      .into()
    });

    Ok(Self {
      common_attributes: JsStatsModuleCommonAttributesWrapper {
        attributes,
        cache_key,
        reason_descriptors: None,
      },
      reason_view_id,
      dependent: stats.dependent,
      issuer_descriptor,
      issuer_path: stats
        .issuer_path
        .map(|path| path.into_iter().map(Into::into).collect()),
      used_exports: stats.used_exports.map(|used_exports| match used_exports {
        StatsUsedExports::Bool(b) => JsStatsUsedExports::A(AtomWrapper::new(b.to_string().into())),
        StatsUsedExports::Vec(v) => JsStatsUsedExports::B(AtomVecWrapper::new(v)),
        StatsUsedExports::Null => JsStatsUsedExports::A(AtomWrapper::new("null".into())),
      }),
      modules,
    })
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleProfile {
  // use f64 to make js side as a number type
  pub factory: f64,
  pub building: f64,
}

impl From<rspack_core::StatsModuleProfile> for JsStatsModuleProfile {
  fn from(value: rspack_core::StatsModuleProfile) -> Self {
    Self {
      // The time is short and no data will be lost when converting from u64 to f64
      factory: value.factory as f64,
      building: value.building as f64,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleIssuer<'a> {
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: JsModuleDescriptorWrapper<'a>,
}

impl<'a> From<rspack_core::StatsModuleIssuer<'a>> for JsStatsModuleIssuer<'a> {
  fn from(stats: rspack_core::StatsModuleIssuer<'a>) -> Self {
    Self {
      module_descriptor: JsModuleDescriptor {
        identifier: stats.identifier.into(),
        name: CowStrWrapper::new(stats.name),
        id: stats.id.map(|s| to_js_module_id(&s)),
      }
      .into(),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleReason<'a> {
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  #[napi(ts_type = "JsModuleDescriptor")]
  pub resolved_module_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  pub module_chunks: Option<u32>,
  pub r#type: Option<&'static str>,
  pub user_request: Option<&'a str>,
  pub explanation: Option<&'static str>,
  pub active: bool,
  pub loc: Option<String>,
}

impl<'a> From<rspack_core::StatsModuleReason<'a>> for JsStatsModuleReason<'a> {
  fn from(stats: rspack_core::StatsModuleReason<'a>) -> Self {
    Self {
      module_descriptor: stats.module_identifier.map(|identifier| {
        JsModuleDescriptor {
          identifier: identifier.into(),
          name: CowStrWrapper::new(stats.module_name.clone().unwrap_or_default()),
          id: stats.module_id.map(|s| to_js_module_id(&s)),
        }
        .into()
      }),
      resolved_module_descriptor: stats.resolved_module_identifier.map(|identifier| {
        JsModuleDescriptor {
          identifier: identifier.into(),
          name: CowStrWrapper::new(stats.module_name.unwrap_or_default()),
          id: stats.resolved_module_id.map(|s| to_js_module_id(&s)),
        }
        .into()
      }),
      module_chunks: stats.module_chunks,
      r#type: stats.r#type,
      user_request: stats.user_request,
      explanation: stats.explanation,
      active: stats.active,
      loc: stats.loc,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsOriginRecord<'a> {
  #[napi(ts_type = "JsModuleDescriptor")]
  pub module_descriptor: Option<JsModuleDescriptorWrapper<'a>>,
  pub loc: String,
  pub request: &'a str,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsSize {
  pub source_type: String,
  pub size: f64,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunk<'a> {
  pub r#type: &'a str,
  pub files: Vec<&'a str>,
  pub auxiliary_files: Vec<&'a str>,
  #[napi(ts_type = "string | number | undefined")]
  pub id: Option<JsStatsChunkId<'a>>,
  pub id_hints: Vec<&'a str>,
  pub hash: Option<&'a str>,
  pub entry: bool,
  pub initial: bool,
  pub names: Vec<&'a str>,
  pub size: f64,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub parents: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub children: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Array<string | number> | undefined")]
  pub siblings: Option<Vec<JsStatsChunkId<'a>>>,
  #[napi(ts_type = "Record<string, Array<string | number>>")]
  pub children_by_order: HashMap<String, Vec<JsStatsOwnedChunkId>>,
  pub runtime: Vec<&'a str>,
  pub reason: Option<&'a str>,
  pub rendered: bool,
  pub sizes: Vec<JsStatsSize>,
  pub origins: Vec<JsOriginRecord<'a>>,
  #[napi(ts_type = "Array<JsStatsModule>")]
  pub modules: Option<ScopedArray<JsStatsModule<'a>>>,
}

impl<'a> JsStatsChunk<'a> {
  fn from_stats(
    stats: StatsChunk<'a>,
    reason_requests: &mut Option<ReasonRequests>,
    runtime_indices: &mut Option<HashMap<Vec<&'a str>, usize>>,
  ) -> Result<Self> {
    let mut runtime = stats.runtime.iter().map(|r| r.as_ref()).collect::<Vec<_>>();
    runtime.sort_unstable();
    let runtime_index = runtime_indices.as_mut().map(|indices| {
      if let Some(index) = indices.get(runtime.as_slice()) {
        *index
      } else {
        let index = indices.len();
        // Use the exact runtime set, including for multi-runtime chunks.
        indices.insert(runtime.clone(), index);
        if let Some(reasons) = reason_requests {
          reasons.runtimes.push(stats.runtime.clone());
        }
        index
      }
    });

    let mut sizes = stats
      .sizes
      .iter()
      .map(|(source_type, size)| JsStatsSize {
        source_type: source_type.to_string(),
        size: *size,
      })
      .collect::<Vec<_>>();
    sizes.sort_by(|a, b| a.source_type.cmp(&b.source_type));
    Ok(JsStatsChunk {
      r#type: stats.r#type,
      files: stats.files,
      auxiliary_files: stats.auxiliary_files,
      id: stats.id.map(to_js_stats_chunk_id),
      entry: stats.entry,
      initial: stats.initial,
      names: stats.names,
      size: stats.size,
      modules: stats
        .modules
        .map(|modules| convert_modules(modules, reason_requests, runtime_index))
        .transpose()?,
      parents: to_js_optional_stats_chunk_ids(stats.parents),
      children: to_js_optional_stats_chunk_ids(stats.children),
      siblings: to_js_optional_stats_chunk_ids(stats.siblings),
      children_by_order: stats
        .children_by_order
        .into_iter()
        .map(|(order, children)| {
          (
            order.to_string(),
            children
              .into_iter()
              .map(to_js_owned_stats_chunk_id)
              .collect(),
          )
        })
        .collect(),
      runtime,
      sizes,
      reason: stats.reason,
      rendered: stats.rendered,
      origins: stats
        .origins
        .into_iter()
        .map(|origin| JsOriginRecord {
          module_descriptor: origin.module_identifier.map(|identifier| {
            JsModuleDescriptor {
              identifier: identifier.into(),
              name: CowStrWrapper::new(origin.module_name),
              id: origin.module_id.map(|s| to_js_module_id(&s)),
            }
            .into()
          }),
          loc: origin.loc,
          request: origin.request,
        })
        .collect::<Vec<_>>(),
      id_hints: stats.id_hints,
      hash: stats.hash,
    })
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroupAsset<'a> {
  pub name: &'a str,
  pub size: f64,
}

impl<'a> From<rspack_core::StatsChunkGroupAsset<'a>> for JsStatsChunkGroupAsset<'a> {
  fn from(stats: rspack_core::StatsChunkGroupAsset<'a>) -> Self {
    Self {
      name: stats.name,
      size: stats.size as f64,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroup<'a> {
  pub name: &'a str,
  #[napi(ts_type = "Array<string | number>")]
  pub chunks: Vec<JsStatsChunkId<'a>>,
  pub assets: Vec<JsStatsChunkGroupAsset<'a>>,
  pub assets_size: f64,
  pub auxiliary_assets: Option<Vec<JsStatsChunkGroupAsset<'a>>>,
  pub auxiliary_assets_size: Option<f64>,
  pub is_over_size_limit: Option<bool>,
  pub children: Option<JsStatsChunkGroupChildren<'a>>,
  pub child_assets: Option<JsStatsChildGroupChildAssets<'a>>,
}

impl<'a> From<rspack_core::StatsChunkGroup<'a>> for JsStatsChunkGroup<'a> {
  fn from(stats: rspack_core::StatsChunkGroup<'a>) -> Self {
    Self {
      name: stats.name,
      chunks: to_js_stats_chunk_ids(stats.chunks),
      assets: stats.assets.into_iter().map(Into::into).collect(),
      assets_size: stats.assets_size as f64,
      auxiliary_assets: stats
        .auxiliary_assets
        .map(|assets| assets.into_iter().map(Into::into).collect()),
      auxiliary_assets_size: stats.auxiliary_assets_size.map(|inner| inner as f64),
      children: stats.children.map(|i| i.into()),
      child_assets: stats.child_assets.map(|i| i.into()),
      is_over_size_limit: stats.is_over_size_limit,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChildGroupChildAssets<'a> {
  pub preload: Option<Vec<&'a str>>,
  pub prefetch: Option<Vec<&'a str>>,
}

impl<'a> From<rspack_core::StatschunkGroupChildAssets<'a>> for JsStatsChildGroupChildAssets<'a> {
  fn from(stats: rspack_core::StatschunkGroupChildAssets<'a>) -> Self {
    Self {
      preload: (!stats.preload.is_empty()).then_some(stats.preload),
      prefetch: (!stats.prefetch.is_empty()).then_some(stats.prefetch),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsChunkGroupChildren<'a> {
  pub preload: Option<Vec<JsStatsChunkGroup<'a>>>,
  pub prefetch: Option<Vec<JsStatsChunkGroup<'a>>>,
}

impl<'a> From<rspack_core::StatsChunkGroupChildren<'a>> for JsStatsChunkGroupChildren<'a> {
  fn from(stats: rspack_core::StatsChunkGroupChildren<'a>) -> Self {
    Self {
      preload: (!stats.preload.is_empty())
        .then(|| stats.preload.into_iter().map(Into::into).collect()),
      prefetch: (!stats.prefetch.is_empty())
        .then(|| stats.prefetch.into_iter().map(Into::into).collect()),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsOptimizationBailout {
  pub inner: String,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsAssetsByChunkName<'a> {
  pub name: &'a str,
  pub files: Vec<&'a str>,
}

impl<'a> From<rspack_core::StatsAssetsByChunkName<'a>> for JsStatsAssetsByChunkName<'a> {
  fn from(stats: rspack_core::StatsAssetsByChunkName<'a>) -> Self {
    Self {
      name: stats.name,
      files: stats.files,
    }
  }
}

#[napi(object, object_to_js = false)]
pub struct JsStatsOptions {
  pub assets: bool,
  pub cache_info: bool,
  pub cached_modules: bool,
  pub chunks: bool,
  pub chunk_group_auxiliary: bool,
  pub chunk_group_children: bool,
  pub chunk_groups: bool,
  pub chunk_modules: bool,
  pub chunk_relations: bool,
  pub depth: bool,
  pub entrypoints: Either<bool, String>,
  pub errors: bool,
  pub hash: bool,
  pub ids: bool,
  pub modules: bool,
  pub module_assets: bool,
  pub nested_modules: bool,
  pub optimization_bailout: bool,
  pub provided_exports: bool,
  pub reasons: bool,
  pub source: bool,
  pub used_exports: bool,
  pub warnings: bool,
}

impl JsStatsOptions {
  fn into_stats_options(self, reason_format: StatsReasonFormat) -> ExtendedStatsOptions {
    let entrypoints = match self.entrypoints {
      Either::A(b) => EntrypointsStatsOption::Bool(b),
      Either::B(s) => EntrypointsStatsOption::String(s),
    };

    ExtendedStatsOptions {
      assets: self.assets,
      cache_info: self.cache_info,
      cached_modules: self.cached_modules,
      chunks: self.chunks,
      chunk_group_auxiliary: self.chunk_group_auxiliary,
      chunk_group_children: self.chunk_group_children,
      chunk_groups: self.chunk_groups,
      chunk_modules: self.chunk_modules,
      chunk_relations: self.chunk_relations,
      depth: self.depth,
      entrypoints,
      errors: self.errors,
      hash: self.hash,
      ids: self.ids,
      modules: self.modules,
      module_assets: self.module_assets,
      nested_modules: self.nested_modules,
      optimization_bailout: self.optimization_bailout,
      provided_exports: self.provided_exports,
      reasons: self.reasons.then_some(reason_format),
      source: self.source,
      used_exports: self.used_exports,
      warnings: self.warnings,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsGetAssets<'a> {
  pub assets: Vec<JsStatsAsset<'a>>,
  pub assets_by_chunk_name: Vec<JsStatsAssetsByChunkName<'a>>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsCacheInfo {
  pub hits: f64,
  pub misses: f64,
  pub reused: f64,
  pub stores: f64,
}

impl From<rspack_core::CacheInfo> for JsStatsCacheInfo {
  fn from(info: rspack_core::CacheInfo) -> Self {
    Self {
      hits: info.hits as f64,
      misses: info.misses as f64,
      reused: info.reused as f64,
      stores: info.stores as f64,
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsCompilation<'a> {
  pub assets: Option<Vec<JsStatsAsset<'a>>>,
  pub assets_by_chunk_name: Option<Vec<JsStatsAssetsByChunkName<'a>>>,
  pub cache_info: Option<HashMap<String, JsStatsCacheInfo>>,
  #[napi(ts_type = "Array<JsStatsChunk>")]
  pub chunks: Option<napi_value>,
  pub entrypoints: Option<Vec<JsStatsChunkGroup<'a>>>,
  #[napi(ts_type = "Array<JsStatsError>")]
  pub errors: napi_value,
  pub hash: Option<&'a str>,
  #[napi(ts_type = "Array<JsStatsModule>")]
  pub modules: Option<napi_value>,
  pub named_chunk_groups: Option<Vec<JsStatsChunkGroup<'a>>>,
  #[napi(ts_type = "Array<JsStatsError>")]
  pub warnings: napi_value,
  pub reason_table: Option<JsStatsReasonTable<'a>>,
}

pub struct JsStatsCompilationWrapper<'a>(JsStatsCompilation<'a>);

impl<'a> ToNapiValue for JsStatsCompilationWrapper<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    let napi_value = unsafe { ToNapiValue::to_napi_value(env, val.0) };
    release_cached_values(env)?;
    napi_value
  }
}

#[napi]
pub struct JsStats {
  inner: SharedReference<JsCompilation, Stats<'static>>,
}

impl JsStats {
  pub fn new(inner: SharedReference<JsCompilation, Stats<'static>>) -> Self {
    Self { inner }
  }
}

#[napi]
impl JsStats {
  #[napi(ts_return_type = "JsStatsCompilation")]
  pub fn to_json(
    &self,
    env: &Env,
    js_options: JsStatsOptions,
  ) -> Result<JsStatsCompilationWrapper<'_>> {
    self.to_json_impl(env, js_options.into_stats_options(StatsReasonFormat::Raw))
  }

  #[napi(ts_return_type = "JsStatsCompilation")]
  pub fn to_json_for_default_factory(
    &self,
    env: &Env,
    js_options: JsStatsOptions,
  ) -> Result<JsStatsCompilationWrapper<'_>> {
    self.to_json_impl(
      env,
      js_options.into_stats_options(StatsReasonFormat::Packed),
    )
  }

  fn to_json_impl(
    &self,
    env: &Env,
    options: ExtendedStatsOptions,
  ) -> Result<JsStatsCompilationWrapper<'_>> {
    self.inner.clear_artifact_fallback_flags();

    let reason_requests = RefCell::new(
      matches!(options.reasons, Some(StatsReasonFormat::Packed)).then(ReasonRequests::default),
    );

    let hash = options.hash.then(|| self.hash()).flatten();
    let cache_info = options
      .cache_info
      .then(|| {
        self
          .inner
          .get_cache_info()
          .into_iter()
          .map(|(name, info)| (name, info.into()))
          .collect::<HashMap<_, _>>()
      })
      .filter(|info| !info.is_empty());

    let (assets, assets_by_chunk_name) = if options.assets {
      let asts = self.assets();
      (Some(asts.assets), Some(asts.assets_by_chunk_name))
    } else {
      (None, None)
    };

    let mut modules = if options.modules {
      let mds = self.modules(&options, &reason_requests)?;
      Some(mds)
    } else {
      None
    };

    let mut chunks = if options.chunks {
      let chks = self.chunks(&options, &reason_requests)?;
      Some(chks)
    } else {
      None
    };

    let reason_table = reason_requests.into_inner().map(|reasons| {
      let lists = self
        .inner
        .get_reason_lists(reasons.lists, &reasons.runtimes);
      let mut packed = PackedReasons::from_lists(lists, reasons.view_count, |origin| {
        self.inner.reason_module_chunks(origin) == Some(0)
      });
      if let Some(modules) = &mut modules {
        packed.seed_modules(modules);
      }
      if let Some(chunks) = &mut chunks {
        for chunk in &mut chunks.0 {
          if let Some(modules) = &mut chunk.modules {
            packed.seed_modules(modules);
          }
        }
      }
      packed.table
    });

    let modules = modules
      .map(|modules| unsafe { ToNapiValue::to_napi_value(env.raw(), modules) })
      .transpose()?;
    let chunks = chunks
      .map(|chunks| unsafe { ToNapiValue::to_napi_value(env.raw(), chunks) })
      .transpose()?;

    let entrypoints = match options.entrypoints {
      EntrypointsStatsOption::Bool(true) | EntrypointsStatsOption::String(_) => {
        Some(self.entrypoints(options.chunk_group_auxiliary, options.chunk_group_children))
      }
      _ => None,
    };

    let named_chunk_groups = options.chunk_groups.then(|| {
      self.named_chunk_groups(options.chunk_group_auxiliary, options.chunk_group_children)
    });

    let errors = self.errors(env)?;

    let warnings = self.warnings(env)?;

    let artifact_fallback_flags = self.inner.artifact_fallback_flags();
    if artifact_fallback_flags != 0 {
      emit_incomplete_stats_warning(env, artifact_fallback_flags)?;
    }

    Ok(JsStatsCompilationWrapper(JsStatsCompilation {
      assets,
      assets_by_chunk_name,
      cache_info,
      chunks,
      entrypoints,
      errors,
      hash,
      modules,
      named_chunk_groups,
      warnings,
      reason_table,
    }))
  }

  fn assets(&self) -> JsStatsGetAssets<'_> {
    let (assets, assets_by_chunk_name) = self.inner.get_assets();
    let assets = assets.into_iter().map(Into::into).collect();
    let assets_by_chunk_name = assets_by_chunk_name.into_iter().map(Into::into).collect();
    JsStatsGetAssets {
      assets,
      assets_by_chunk_name,
    }
  }

  fn modules<'a>(
    &'a self,
    options: &ExtendedStatsOptions,
    reason_requests: &RefCell<Option<ReasonRequests>>,
  ) -> Result<ScopedArray<JsStatsModule<'a>>> {
    self
      .inner
      .get_modules(options, |res| {
        convert_modules(res, &mut reason_requests.borrow_mut(), None)
      })
      .to_napi_result()?
  }

  fn chunks<'a>(
    &'a self,
    options: &ExtendedStatsOptions,
    reason_requests: &RefCell<Option<ReasonRequests>>,
  ) -> Result<ScopedArray<JsStatsChunk<'a>>> {
    self
      .inner
      .get_chunks(options, |res| {
        let mut reason_requests = reason_requests.borrow_mut();
        let mut runtime_indices = options.reasons.is_some().then(HashMap::default);
        res
          .into_iter()
          .map(|chunk| JsStatsChunk::from_stats(chunk, &mut reason_requests, &mut runtime_indices))
          .collect::<Result<Vec<_>>>()
          .map(ScopedArray)
      })
      .to_napi_result()?
  }

  fn entrypoints(
    &self,
    chunk_group_auxiliary: bool,
    chunk_group_children: bool,
  ) -> Vec<JsStatsChunkGroup<'_>> {
    self
      .inner
      .get_entrypoints(chunk_group_auxiliary, chunk_group_children)
      .into_iter()
      .map(Into::into)
      .collect()
  }

  fn named_chunk_groups(
    &self,
    chunk_group_auxiliary: bool,
    chunk_group_children: bool,
  ) -> Vec<JsStatsChunkGroup<'_>> {
    self
      .inner
      .get_named_chunk_groups(chunk_group_auxiliary, chunk_group_children)
      .into_iter()
      .map(Into::into)
      .collect()
  }

  fn errors(&self, env: &Env) -> napi::Result<napi_value> {
    self.inner.get_errors(|errors| {
      let val = errors
        .into_iter()
        .map(JsStatsError::from)
        .collect::<Vec<_>>();
      unsafe { ToNapiValue::to_napi_value(env.raw(), val) }
    })
  }

  fn warnings(&self, env: &Env) -> napi::Result<napi_value> {
    self.inner.get_warnings(|warnings| {
      let val = warnings
        .into_iter()
        .map(JsStatsError::from)
        .collect::<Vec<_>>();
      unsafe { ToNapiValue::to_napi_value(env.raw(), val) }
    })
  }

  #[napi]
  pub fn get_logging(&self, accepted_types: u32) -> Vec<JsLog> {
    self
      .inner
      .get_logging()
      .filter(|log| {
        let bit = log.1.to_bit_flag();
        accepted_types & bit == bit
      })
      .map(Into::into)
      .collect()
  }

  fn hash(&self) -> Option<&str> {
    self.inner.get_hash()
  }
}

fn emit_incomplete_stats_warning(env: &Env, artifact_fallback_flags: u8) -> Result<()> {
  let fallback_artifacts = Stats::artifact_fallback_names(artifact_fallback_flags);
  if fallback_artifacts.is_empty() {
    return Ok(());
  }

  let artifact_list = fallback_artifacts.join(", ");
  let message = format!(
    "Stats output may be incomplete because some compilation artifacts were unavailable ({artifact_list}). \
For complete stats data, call `stats.toJson()` inside `compiler.hooks.done`."
  );

  let global = env.get_global()?;
  let console = global.get_named_property::<Object>("console")?;
  let warn = console.get_named_property::<Function<'_, (String,), ()>>("warn")?;
  warn.apply(console, (message,))?;
  Ok(())
}

pub fn create_stats_warnings<'a>(
  env: &'a Env,
  compilation: &rspack_core::Compilation,
  warnings: Vec<RspackError>,
  colored: Option<bool>,
) -> Result<Array<'a>> {
  let stats = compilation.get_stats();
  let Some(module_graph) = stats.module_graph() else {
    return env.create_array(0);
  };

  let mut diagnostics = warnings
    .into_iter()
    .map(|warning| warning.into_diagnostic(Severity::Warning))
    .collect::<Vec<_>>();

  let stats_warnings = rspack_core::create_stats_errors(
    compilation,
    module_graph,
    &mut diagnostics,
    colored.unwrap_or(false),
  );

  let mut array = env.create_array(stats_warnings.len() as u32)?;
  let raw_env = env.raw();
  for (i, warning) in stats_warnings.into_iter().enumerate() {
    let js_warning = JsStatsError::from(warning);
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, js_warning)? };
    let object = unsafe { Object::from_napi_value(raw_env, napi_val)? };
    array.set_element(i as u32, object)?;
  }

  release_cached_values(raw_env)?;
  Ok(array)
}
