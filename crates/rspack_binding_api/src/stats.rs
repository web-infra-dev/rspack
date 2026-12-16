//! Build one JS stats snapshot from a compilation. Graph traversal stays in
//! Rust. Only the final table writers and snapshot registry touch Node-API.
use std::borrow::Cow;

use napi::{
  Env,
  bindgen_prelude::{Either, Function, JsObjectValue, Object, Reference, Result, ToNapiValue},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_intern::Atom;
use rspack_util::numeric_id_value;
use rustc_hash::FxHashMap as HashMap;

use crate::{compilation::JsCompilation, logging::JsLog};

mod assets;
mod chunk_groups;
mod chunks;
mod context;
mod diagnostics;
mod module_data;
mod module_snapshot;
mod modules;
mod reason_data;
mod reasons;
mod sizes;
mod snapshots;

use assets::{JsStatsAsset, JsStatsAssetsByChunkName};
use chunk_groups::JsStatsChunkGroup;
use chunks::StatsChunk;
use context::Stats;
pub(crate) use diagnostics::create_stats_warnings;
use module_data::{JsStatsModuleData, ModuleTable};
use module_snapshot::ModuleSnapshot;
use modules::{ModuleCollector, StatsModule, StatsSourceTypeSize};
use reason_data::{JsStatsReasonTable, PackedReasons, ReasonRequests};
use sizes::JsStatsSizes;
use snapshots::ModuleSnapshotRegistry;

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

type JsStatsChunkId<'a> = Either<&'a str, u32>;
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

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleProfile {
  // use f64 to make js side as a number type
  pub factory: f64,
  pub building: f64,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsOptimizationBailout {
  pub inner: String,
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
  pub chunk_origins: Option<bool>,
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
  compilation: Reference<JsCompilation>,
}

impl JsStats {
  pub(crate) fn new(compilation: Reference<JsCompilation>) -> Self {
    Self { compilation }
  }
}

#[napi]
impl JsStats {
  #[napi(ts_return_type = "JsStatsCompilation")]
  pub fn to_json(&self, env: &Env, js_options: JsStatsOptions) -> Result<JsStatsCompilation<'_>> {
    Stats::new(JsCompilation::as_ref(&self.compilation)?).collect_json(env, &js_options)
  }

  #[napi]
  pub fn get_logging(&self, accepted_types: u32) -> Result<Vec<JsLog>> {
    let compilation = JsCompilation::as_ref(&self.compilation)?;
    let mut logs = Vec::new();
    for entry in compilation.get_logging().iter() {
      let (name, items) = entry.pair();
      logs.extend(
        items
          .iter()
          .filter(|item| {
            let bit = item.to_bit_flag();
            accepted_types & bit == bit
          })
          .map(|log| JsLog::from((name.clone(), log.clone()))),
      );
    }
    logs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(logs)
  }
}

impl<'a> Stats<'a> {
  fn collect_json(&self, env: &Env, options: &JsStatsOptions) -> Result<JsStatsCompilation<'a>> {
    let mut snapshots = ModuleSnapshotRegistry::new(env, self.compilation);
    let hash = options.hash.then(|| self.compilation.get_hash()).flatten();
    let cache_info = options
      .cache_info
      .then(|| {
        self
          .compilation
          .cache
          .cache_info()
          .into_iter()
          .map(|(name, info)| (name, info.into()))
          .collect::<HashMap<_, _>>()
      })
      .filter(|info| !info.is_empty());

    let (assets, assets_by_chunk_name) = if options.assets {
      let result = self.get_assets();
      (Some(result.assets), Some(result.assets_by_chunk_name))
    } else {
      (None, None)
    };

    let has_module_table = options.modules || (options.chunks && options.chunk_modules);
    let counts = if has_module_table {
      self.diagnostic_counts()
    } else {
      Default::default()
    };
    let collector = if options.modules || options.chunks {
      ModuleCollector::new(self, options, &counts)
    } else {
      None
    };
    let top_modules = if options.modules {
      collector
        .as_ref()
        .map_or_default(ModuleCollector::get_modules)
    } else {
      Vec::new()
    };
    let chunks = options.chunks.then(|| {
      collector
        .as_ref()
        .map_or_default(ModuleCollector::get_chunks)
    });
    let mut reasons = (has_module_table && options.reasons).then(|| {
      let mut requests = ReasonRequests::default();
      requests.add_list(&top_modules, None);
      if let Some(chunks) = &chunks {
        requests.add_chunks(chunks);
      }
      let lists = self.get_reason_lists(requests.lists);
      PackedReasons::from_lists(
        lists,
        requests.view_count,
        requests.module_views,
        |origin| self.reason_module_chunks(origin),
      )
    });
    let mut module_table = has_module_table
      .then(|| ModuleTable::new(env, top_modules, options, reasons.as_mut(), &mut snapshots))
      .transpose()?;
    let chunks = chunks
      .map(|chunks| {
        chunks::write_chunks(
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
      Either::A(true) | Either::B(_) => {
        Some(self.get_entrypoints(options.chunk_group_auxiliary, options.chunk_group_children))
      }
      _ => None,
    };

    let named_chunk_groups = options.chunk_groups.then(|| {
      self.get_named_chunk_groups(options.chunk_group_auxiliary, options.chunk_group_children)
    });

    let (errors, warnings) = self.diagnostics(env, &mut snapshots)?;
    let reason_table = reasons
      .map(|reasons| reasons.finish(&mut snapshots))
      .transpose()?;

    let artifact_fallback_flags = self.artifact_fallback_flags();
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
