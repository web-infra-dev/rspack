use std::{borrow::Cow, cmp::Ordering, ptr, sync::Arc};

use napi::{
  Env,
  bindgen_prelude::{Array, FromNapiValue, Function, JsObjectValue, Object, check_status},
  sys::{self, napi_env, napi_value},
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierSet};
use rspack_core::{
  EntrypointsStatsOption, ExtendedStatsOptions, ModuleId, Stats, StatsChunk, StatsModule,
  StatsSourceTypeSize,
  rspack_sources::{RawBufferSource, Source, SourceValue},
};
use rspack_error::Severity;
use rspack_intern::Atom;
use rspack_napi::napi::{
  Either,
  bindgen_prelude::{Buffer, Result, SharedReference, ToNapiValue},
};
use rspack_util::{numeric_id_value, ryu_js};
use rustc_hash::FxHashMap as HashMap;

use crate::{
  chunk_graph::{JsModuleId, to_js_module_id},
  compilation::JsCompilation,
  error::{RspackError, RspackResultToNapiResultExt},
  identifier::JsIdentifier,
  logging::JsLog,
};

mod module_data;
mod reason_data;
mod snapshots;
use module_data::{JsStatsModuleData, ModuleTable, collect_shared_module_identifiers};
use reason_data::{JsStatsReasonTable, PackedReasons, ReasonRequests};
use snapshots::{ModuleSnapshotRegistry, define_properties, property, set_property};

pub struct JsCowStr<'a>(Cow<'a, str>);

impl<'a> JsCowStr<'a> {
  pub fn new(s: Cow<'a, str>) -> Self {
    Self(s)
  }
}

impl<'a> ToNapiValue for JsCowStr<'a> {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> Result<napi::sys::napi_value> {
    unsafe { ToNapiValue::to_napi_value(env, val.0.as_ref()) }
  }
}

pub struct JsStringSlice<'a>(&'a [String]);

impl<'a> JsStringSlice<'a> {
  pub fn new(slice: &'a [String]) -> Self {
    Self(slice)
  }
}

impl<'a> ToNapiValue for JsStringSlice<'a> {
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

pub struct JsAtomVec(Vec<Atom>);

impl JsAtomVec {
  pub fn new(atom_vec: Vec<Atom>) -> Self {
    Self(atom_vec)
  }
}

impl ToNapiValue for JsAtomVec {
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
pub struct JsStatsError<'a> {
  pub name: Option<String>,
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: Option<napi_value>,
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
  pub module_trace: Vec<JsStatsModuleTrace>,
}

impl<'a> JsStatsError<'a> {
  fn from_stats(
    stats: rspack_core::StatsError<'a>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Self> {
    let module_trace = stats
      .module_trace
      .into_iter()
      .map(|trace| JsStatsModuleTrace::from_stats(trace, snapshots))
      .collect::<Result<_>>()?;
    let module = stats
      .module_identifier
      .map(|identifier| {
        snapshots.reference(identifier, || {
          (stats.module_name.unwrap_or_default(), stats.module_id)
        })
      })
      .transpose()?;
    Ok(Self {
      name: stats.name,
      module,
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
      module_trace,
    })
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTrace {
  #[napi(ts_type = "ModuleSnapshot")]
  pub origin: napi_value,
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: napi_value,
  pub dependencies: Vec<JsStatsModuleTraceDependency>,
}

impl JsStatsModuleTrace {
  fn from_stats<'a>(
    stats: rspack_core::StatsModuleTrace<'a>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Self> {
    let mut reference = |module: rspack_core::StatsModuleReference<'a>| {
      snapshots.reference(module.identifier, || (module.name, module.id))
    };
    Ok(Self {
      origin: reference(stats.origin)?,
      module: reference(stats.module)?,
      dependencies: stats.dependencies.into_iter().map(Into::into).collect(),
    })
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

type JsStatsModuleSource<'a> = Either<JsCowStr<'a>, Buffer>;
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

#[derive(Default)]
#[napi(object, object_from_js = false, object_to_js = false)]
pub struct ModuleSnapshot<'a> {
  pub r#type: Option<&'static str>,
  pub module_type: Option<&'static str>,
  #[napi(ts_type = "string")]
  pub layer: Option<JsCowStr<'a>>,
  pub size: Option<f64>,
  #[napi(ts_type = "Record<string, number>")]
  pub sizes: Option<JsStatsSizes>,
  pub built: Option<bool>,
  pub code_generated: Option<bool>,
  pub build_time_executed: Option<bool>,
  pub cached: Option<bool>,

  // module$visible
  #[napi(ts_type = "string")]
  pub identifier: Option<JsIdentifier>,
  #[napi(ts_type = "string")]
  pub name: Option<JsCowStr<'a>>,
  #[napi(ts_type = "string | number | null")]
  pub id: Option<JsModuleId>,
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

  // providedExports
  #[napi(ts_type = "Array<string>")]
  pub provided_exports: Option<JsAtomVec>,

  // optimizationBailout
  #[napi(ts_type = "Array<string>")]
  pub optimization_bailout: Option<Vec<JsCowStr<'a>>>,

  // depth
  pub depth: Option<u32>,

  // source
  #[napi(ts_type = "string | Buffer")]
  pub source: Option<Either<JsCowStr<'a>, Buffer>>,

  #[napi(ts_type = "ModuleSnapshot")]
  pub issuer: Option<napi_value>,
  #[napi(ts_type = "Array<ModuleSnapshot>")]
  pub issuer_path: Option<Vec<napi_value>>,
}

impl<'a> ModuleSnapshot<'a> {
  fn from_stats(stats: StatsModule<'a>) -> Self {
    let source = stats.source.map(|source| match source.source() {
      SourceValue::String(string) => JsStatsModuleSource::A(JsCowStr::new(string)),
      SourceValue::Buffer(bytes) => JsStatsModuleSource::B(Buffer::from(bytes.to_vec())),
    });

    let mut sizes = stats.sizes;
    sizes.sort_by(compare_module_sizes);
    Self {
      r#type: Some(stats.r#type),
      module_type: Some(stats.module_type.as_str()),
      layer: stats.layer.map(JsCowStr::new),
      size: Some(stats.size),
      sizes: Some(JsStatsSizes(sizes)),
      built: Some(stats.built),
      code_generated: Some(stats.code_generated),
      build_time_executed: Some(stats.build_time_executed),
      depth: stats.depth.map(|d| d as u32),
      chunks: to_js_optional_stats_chunk_ids(stats.chunks),
      name_for_condition: stats.name_for_condition,
      assets: stats.assets,
      source,
      orphan: stats.orphan,
      provided_exports: stats.provided_exports.map(JsAtomVec::new),
      optimization_bailout: stats
        .optimization_bailout
        .map(|v| v.into_iter().map(JsCowStr::new).collect()),
      pre_order_index: stats.pre_order_index,
      post_order_index: stats.post_order_index,
      cached: Some(stats.cached),
      cacheable: stats.cacheable,
      optional: stats.optional,
      failed: stats.failed,
      errors: stats.errors,
      warnings: stats.warnings,
      ..Default::default()
    }
  }

  fn for_reference(identifier: Identifier, name: &'a str, id: Option<&ModuleId>) -> Self {
    Self {
      identifier: Some(identifier.into()),
      name: Some(JsCowStr::new(Cow::Borrowed(name))),
      id: id.map(to_js_module_id),
      ..Default::default()
    }
  }

  fn update(self, env: napi_env, object: napi_value) -> Result<()> {
    macro_rules! define {
      ($($field:ident => $key:literal),+ $(,)?) => {{
        let mut properties = [property(c"", ptr::null_mut()); [$($key),+].len()];
        let mut count = 0;
        $(
          if let Some(value) = self.$field {
            let value = unsafe { ToNapiValue::to_napi_value(env, value) }?;
            properties[count] = property($key, value);
            count += 1;
          }
        )+
        if count != 0 {
          define_properties(env, object, &properties[..count])?;
        }
      }};
    }
    macro_rules! optional {
      ($($field:ident => $key:literal),+ $(,)?) => {$(
        if let Some(value) = self.$field {
          let value = unsafe { ToNapiValue::to_napi_value(env, value) }?;
          set_property(env, object, $key, value)?;
        }
      )+};
    }
    define!(identifier => c"identifier", name => c"name");
    optional!(id => c"id");
    define!(
      r#type => c"type",
      module_type => c"moduleType",
      size => c"size",
      sizes => c"sizes",
      built => c"built",
      code_generated => c"codeGenerated",
      build_time_executed => c"buildTimeExecuted",
      cached => c"cached",
    );
    optional!(
      layer => c"layer",
      name_for_condition => c"nameForCondition",
      pre_order_index => c"preOrderIndex",
      post_order_index => c"postOrderIndex",
      cacheable => c"cacheable",
      optional => c"optional",
      orphan => c"orphan",
      failed => c"failed",
      errors => c"errors",
      warnings => c"warnings",
      chunks => c"chunks",
      assets => c"assets",
      provided_exports => c"providedExports",
      optimization_bailout => c"optimizationBailout",
      depth => c"depth",
      source => c"source",
      issuer => c"issuer",
      issuer_path => c"issuerPath",
    );
    Ok(())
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
pub struct JsOriginRecord<'a> {
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: Option<napi_value>,
  pub loc: String,
  pub request: &'a str,
}

pub struct JsStatsSizes(Vec<StatsSourceTypeSize>);

fn compare_module_sizes(a: &StatsSourceTypeSize, b: &StatsSourceTypeSize) -> Ordering {
  let a_type = a.source_type.as_str();
  let b_type = b.source_type.as_str();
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
    .chain(b_number.format(b.size).bytes())
    .cmp(
      a_type
        .bytes()
        .chain(separator)
        .chain(a_number.format(a.size).bytes()),
    )
    // Preserve ascending source type order when the combined keys match.
    .then_with(|| a_type.cmp(b_type))
}

fn size_property(
  env: napi_env,
  entry: &StatsSourceTypeSize,
) -> Result<sys::napi_property_descriptor> {
  // The property name and value are valid in the scope converting this stats record.
  let name = unsafe { ToNapiValue::to_napi_value(env, entry.source_type.as_str()) }?;
  let value = unsafe { ToNapiValue::to_napi_value(env, entry.size) }?;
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
        check_status!(unsafe { sys::napi_define_properties(env, object, 1, &property) })?;
      }
      entries => {
        let properties = entries
          .iter()
          .map(|entry| size_property(env, entry))
          .collect::<Result<Vec<_>>>()?;
        check_status!(unsafe {
          sys::napi_define_properties(env, object, properties.len(), properties.as_ptr())
        })?;
      }
    }
    Ok(object)
  }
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
  #[napi(ts_type = "Record<string, number>")]
  pub sizes: JsStatsSizes,
  pub origins: Vec<JsOriginRecord<'a>>,
  pub module_list_id: Option<u32>,
}

impl<'a> JsStatsChunk<'a> {
  fn from_stats(
    stats: StatsChunk<'a>,
    module_list_id: Option<u32>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Self> {
    let mut runtime = stats.runtime.iter().map(|r| r.as_ref()).collect::<Vec<_>>();
    runtime.sort_unstable();

    let mut sizes = stats
      .sizes
      .into_iter()
      .map(|(source_type, size)| StatsSourceTypeSize { source_type, size })
      .collect::<Vec<_>>();
    sizes.sort_by(|a, b| a.source_type.as_str().cmp(b.source_type.as_str()));

    Ok(Self {
      r#type: stats.r#type,
      files: stats.files,
      auxiliary_files: stats.auxiliary_files,
      id: stats.id.map(to_js_stats_chunk_id),
      entry: stats.entry,
      initial: stats.initial,
      names: stats.names,
      size: stats.size,
      module_list_id,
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
      sizes: JsStatsSizes(sizes),
      reason: stats.reason,
      rendered: stats.rendered,
      origins: stats
        .origins
        .into_iter()
        .map(|origin| {
          let module = origin
            .module_identifier
            .map(|identifier| {
              snapshots.reference(identifier, || (origin.module_name, origin.module_id))
            })
            .transpose()?;
          Ok(JsOriginRecord {
            module,
            loc: origin.loc,
            request: origin.request,
          })
        })
        .collect::<Result<_>>()?,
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

impl From<JsStatsOptions> for ExtendedStatsOptions {
  fn from(value: JsStatsOptions) -> Self {
    let entrypoints = match value.entrypoints {
      Either::A(b) => EntrypointsStatsOption::Bool(b),
      Either::B(s) => EntrypointsStatsOption::String(s),
    };

    Self {
      assets: value.assets,
      cache_info: value.cache_info,
      cached_modules: value.cached_modules,
      chunks: value.chunks,
      chunk_group_auxiliary: value.chunk_group_auxiliary,
      chunk_group_children: value.chunk_group_children,
      chunk_groups: value.chunk_groups,
      chunk_modules: value.chunk_modules,
      chunk_relations: value.chunk_relations,
      depth: value.depth,
      entrypoints,
      errors: value.errors,
      hash: value.hash,
      ids: value.ids,
      modules: value.modules,
      module_assets: value.module_assets,
      nested_modules: value.nested_modules,
      optimization_bailout: value.optimization_bailout,
      provided_exports: value.provided_exports,
      reasons: value.reasons,
      source: value.source,
      used_exports: value.used_exports,
      warnings: value.warnings,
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
  /// The shared snapshot table, addressed by snapshot index. The top-level
  /// module list occupies the first `moduleData.moduleRowOffsets[1]` entries.
  #[napi(ts_type = "Array<ModuleSnapshot>")]
  pub modules: Option<napi_value>,
  pub module_data: Option<JsStatsModuleData>,
  pub reason_table: Option<JsStatsReasonTable<'a>>,
  pub named_chunk_groups: Option<Vec<JsStatsChunkGroup<'a>>>,
  #[napi(ts_type = "Array<JsStatsError>")]
  pub warnings: napi_value,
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
  pub fn to_json(&self, env: &Env, js_options: JsStatsOptions) -> Result<JsStatsCompilation<'_>> {
    self.inner.clear_artifact_fallback_flags();
    self.collect_json(env, &ExtendedStatsOptions::from(js_options))
  }

  fn collect_json(
    &self,
    env: &Env,
    options: &ExtendedStatsOptions,
  ) -> Result<JsStatsCompilation<'_>> {
    let mut snapshots = ModuleSnapshotRegistry::new(env);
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

    let optimization = &self.inner.options().optimization;
    let share_module_optimization_details = options.chunks
      && options.chunk_modules
      && (options.optimization_bailout
        || (options.used_exports && optimization.used_exports.is_enable())
        || (options.provided_exports && optimization.provided_exports));
    let top_modules = if options.modules {
      let modules = if share_module_optimization_details {
        self
          .inner
          .get_modules_with_deferred_optimization_details(options, |modules| modules)
      } else {
        self.inner.get_modules(options, |modules| modules)
      };
      modules.to_napi_result()?
    } else {
      Vec::new()
    };
    let has_module_table = options.modules || (options.chunks && options.chunk_modules);
    let mut reason_requests = (has_module_table && options.reasons).then(ReasonRequests::default);
    if let Some(requests) = &mut reason_requests {
      requests.add_list(&top_modules, None);
    }
    let collect_chunks = || {
      let chunks = if share_module_optimization_details {
        self
          .inner
          .get_chunks_with_deferred_optimization_details(options, |chunks| chunks)
      } else {
        self.inner.get_chunks(options, |chunks| chunks)
      };
      chunks.to_napi_result()
    };
    let pending_chunks = (options.chunks
      && options.chunk_modules
      && (options.reasons || share_module_optimization_details))
      .then(collect_chunks)
      .transpose()?;
    if let (Some(requests), Some(chunks)) = (&mut reason_requests, &pending_chunks) {
      requests.add_chunks(chunks);
    }
    let mut reasons = reason_requests.map(|requests| {
      let lists = self
        .inner
        .get_reason_lists(requests.lists, &requests.runtimes);
      PackedReasons::from_lists(
        lists,
        requests.view_count,
        requests.module_views,
        |origin| self.inner.reason_module_chunks(origin),
      )
    });

    let shared_optimization_details = if share_module_optimization_details {
      let mut identifiers = IdentifierSet::default();
      collect_shared_module_identifiers(&top_modules, &mut identifiers);
      for chunk in pending_chunks.as_deref().unwrap_or_default() {
        if let Some(modules) = &chunk.modules {
          collect_shared_module_identifiers(modules, &mut identifiers);
        }
      }
      self
        .inner
        .get_shared_module_optimization_details(identifiers, options)
    } else {
      Default::default()
    };
    let mut module_table = has_module_table
      .then(|| {
        ModuleTable::new(
          env,
          top_modules,
          shared_optimization_details,
          options,
          reasons.as_mut(),
          &mut snapshots,
        )
      })
      .transpose()?;
    let chunks = options
      .chunks
      .then(|| {
        let chunks = match pending_chunks {
          Some(chunks) => chunks,
          None => collect_chunks()?,
        };
        self.chunks(
          env,
          chunks,
          module_table.as_mut(),
          reasons.as_mut(),
          &mut snapshots,
        )
      })
      .transpose()?;
    let (modules, module_data) = match module_table {
      Some(table) => {
        let (modules, data) = table.finish()?;
        (Some(modules), Some(data))
      }
      None => (None, None),
    };

    let entrypoints = match options.entrypoints {
      EntrypointsStatsOption::Bool(true) | EntrypointsStatsOption::String(_) => {
        Some(self.entrypoints(options.chunk_group_auxiliary, options.chunk_group_children))
      }
      _ => None,
    };

    let named_chunk_groups = options.chunk_groups.then(|| {
      self.named_chunk_groups(options.chunk_group_auxiliary, options.chunk_group_children)
    });

    let errors = self
      .inner
      .get_errors(|errors| Self::diagnostics(env, errors, &mut snapshots))?;
    let warnings = self
      .inner
      .get_warnings(|warnings| Self::diagnostics(env, warnings, &mut snapshots))?;
    let reason_table = reasons
      .map(|reasons| reasons.finish(&mut snapshots))
      .transpose()?;

    let artifact_fallback_flags = self.inner.artifact_fallback_flags();
    if artifact_fallback_flags != 0 {
      emit_incomplete_stats_warning(env, artifact_fallback_flags)?;
    }

    Ok(JsStatsCompilation {
      assets,
      assets_by_chunk_name,
      cache_info,
      chunks,
      entrypoints,
      errors,
      hash,
      modules,
      module_data,
      reason_table,
      named_chunk_groups,
      warnings,
    })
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

  fn chunks<'a>(
    &self,
    env: &Env,
    chunks: Vec<StatsChunk<'a>>,
    mut module_table: Option<&mut ModuleTable<'_, 'a>>,
    mut reasons: Option<&mut PackedReasons<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<napi_value> {
    let len = u32::try_from(chunks.len())
      .map_err(|_| napi::Error::from_reason("Stats chunk count exceeds the u32 range"))?;
    let mut array = env.create_array(len)?;
    for (index, mut chunk) in chunks.into_iter().enumerate() {
      let modules = chunk.modules.take();
      let list_id = if let Some(modules) = &modules {
        Some(
          module_table
            .as_mut()
            .expect("chunk module table is enabled")
            .reserve_list(modules.len())?,
        )
      } else {
        None
      };
      let chunk = JsStatsChunk::from_stats(chunk, list_id, snapshots)?;
      env.run_in_scope(|| array.set(index as u32, chunk))?;
      if let (Some(list_id), Some(modules)) = (list_id, modules) {
        module_table
          .as_mut()
          .expect("chunk module table is enabled")
          .write_list(list_id, modules, reasons.as_deref_mut(), snapshots)?;
      }
    }
    unsafe { ToNapiValue::to_napi_value(env.raw(), array) }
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

  fn diagnostics<'a>(
    env: &Env,
    diagnostics: Vec<rspack_core::StatsError<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<napi_value> {
    let diagnostics = diagnostics
      .into_iter()
      .map(|error| JsStatsError::from_stats(error, snapshots))
      .collect::<Result<Vec<_>>>()?;
    unsafe { ToNapiValue::to_napi_value(env.raw(), diagnostics) }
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
  let mut snapshots = ModuleSnapshotRegistry::new(env);
  for (i, warning) in stats_warnings.into_iter().enumerate() {
    let js_warning = JsStatsError::from_stats(warning, &mut snapshots)?;
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, js_warning)? };
    let object = unsafe { Object::from_napi_value(raw_env, napi_val)? };
    array.set_element(i as u32, object)?;
  }

  Ok(array)
}
