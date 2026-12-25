use std::{borrow::Cow, ptr};

use napi::{
  bindgen_prelude::{Buffer, Either, Result, ToNapiValue},
  sys::{napi_env, napi_value},
};
use napi_derive::napi;
use rspack_collections::Identifier;
use rspack_core::{
  ModuleId,
  rspack_sources::{Source, SourceValue},
};
use rspack_util::sort::SortExt;

use super::{
  JsAtomVec, JsCowStr, JsStatsChunkId, StatsModule,
  sizes::{JsStatsSizes, compare_module_sizes},
  snapshots::{define_properties, property, set_property},
  to_js_optional_stats_chunk_ids,
};
use crate::{
  chunk_graph::{JsModuleId, to_js_module_id},
  identifier::JsIdentifier,
};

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
  pub(super) fn from_stats(stats: StatsModule<'a>) -> Self {
    let source = stats.source.map(|source| match source.source() {
      SourceValue::String(string) => Either::A(JsCowStr(string)),
      SourceValue::Buffer(bytes) => Either::B(Buffer::from(bytes.to_vec())),
    });

    let mut sizes = stats.sizes;
    sizes.sort_insertion_by(compare_module_sizes);
    Self {
      r#type: Some("module"),
      module_type: Some(stats.module_type.as_str()),
      layer: stats.layer.map(JsCowStr),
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
      provided_exports: stats.provided_exports.map(JsAtomVec),
      optimization_bailout: stats
        .optimization_bailout
        .map(|v| v.into_iter().map(JsCowStr).collect()),
      pre_order_index: stats.pre_order_index,
      post_order_index: stats.post_order_index,
      cached: Some(!stats.built && !stats.code_generated),
      cacheable: stats.cacheable,
      optional: stats.optional,
      failed: stats.errors.map(|count| count > 0),
      errors: stats.errors,
      warnings: stats.warnings,
      ..Default::default()
    }
  }

  pub(super) fn for_reference(
    identifier: Identifier,
    name: &'a str,
    id: Option<&ModuleId>,
  ) -> Self {
    Self {
      identifier: Some(identifier.into()),
      name: Some(JsCowStr(Cow::Borrowed(name))),
      id: id.map(to_js_module_id),
      ..Default::default()
    }
  }

  pub(super) fn update(self, env: napi_env, object: napi_value) -> Result<()> {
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
