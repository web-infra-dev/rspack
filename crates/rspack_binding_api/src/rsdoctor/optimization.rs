use napi::Either;
use napi_derive::napi;
use rspack_plugin_rsdoctor::optimization::{RsdoctorOptimizationPlugin, SplitTemplate};

use crate::raw_options::RawSplitChunksOptions;

#[napi(object, object_to_js = false)]
pub struct JsRsdoctorTrial {
  pub min_size: Option<u32>,
  pub pure: Option<Vec<String>>,
}

#[napi(object, object_from_js = false)]
pub struct JsRsdoctorTimings {
  pub snapshot: f64,
  pub restore: f64,
  pub tree_shaking: f64,
  pub build_chunk_graph: f64,
  pub optimize_chunks: f64,
}

#[napi(object, object_to_js = false)]
pub struct RawRsdoctorOptimization<'a> {
  pub split_chunks: RawSplitChunksOptions<'a>,
  pub merge_duplicates: bool,
  pub remove_empty: bool,
}

impl RawRsdoctorOptimization<'_> {
  pub fn into_plugin(self) -> napi::Result<RsdoctorOptimizationPlugin> {
    let raw = self.split_chunks;
    let groups = raw.cache_groups.as_deref().unwrap_or_default();
    let fallback = raw
      .fallback_cache_group
      .as_ref()
      .and_then(|f| f.min_size.as_ref());
    if !matches!(raw.min_size, Some(Either::A(_)))
      || matches!(raw.min_remaining_size, Some(Either::B(_)))
      || matches!(fallback, Some(Either::B(_)))
      || groups.iter().any(|g| {
        matches!(g.min_size, Some(Either::B(_)))
          || matches!(g.min_remaining_size, Some(Either::B(_)))
      })
    {
      return Err(napi::Error::from_reason(
        "Rsdoctor trials require numeric minSize and minRemainingSize",
      ));
    }
    let inherited = groups
      .iter()
      .map(|g| {
        let min = !g.enforce.unwrap_or_default() && g.min_size.is_none();
        (
          min,
          min && g.min_remaining_size.is_none() && raw.min_remaining_size.is_none(),
        )
      })
      .collect();
    let fallback_inherits = fallback.is_none();
    let normalized = RawSplitChunksOptions::normalize(raw);
    let template = SplitTemplate {
      options: normalized.options,
      names: normalized.name_batch_getters,
      inherited,
      fallback_inherits,
      merge_duplicates: self.merge_duplicates,
      remove_empty: self.remove_empty,
    };
    Ok(RsdoctorOptimizationPlugin::new(template))
  }
}
