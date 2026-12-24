//! Adapter for the existing createNativePlugin entry point. Keep the reporting
//! plugin, its options and the five Rsdoctor report hooks independent of trials.
use napi::{
  Either, Env, Unknown,
  bindgen_prelude::{FromNapiValue, JsObjectValue, Object, Promise},
};
use rspack_core::BoxPlugin;
use rspack_error::error;
use rspack_plugin_rsdoctor::optimization::{RsdoctorOptimizationPlugin, SplitTemplate, Trial};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{compiler_scoped_tsfn::CompilerScopedTsFnHandle, raw_options::RawSplitChunksOptions};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
  min_size: Option<u32>,
  #[serde(default)]
  pure: Vec<String>,
}

pub(crate) fn create(_env: Env, options: Unknown<'_>) -> napi::Result<BoxPlugin> {
  let options = Object::from_unknown(options)?;
  let raw: RawSplitChunksOptions<'_> = options.get_named_property("splitChunks")?;
  let groups = raw.cache_groups.as_deref().unwrap_or_default();
  let fallback = raw
    .fallback_cache_group
    .as_ref()
    .and_then(|f| f.min_size.as_ref());
  if !matches!(raw.min_size, Some(Either::A(_)))
    || matches!(raw.min_remaining_size, Some(Either::B(_)))
    || matches!(fallback, Some(Either::B(_)))
    || groups.iter().any(|g| {
      matches!(g.min_size, Some(Either::B(_))) || matches!(g.min_remaining_size, Some(Either::B(_)))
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
    merge_duplicates: options.get_named_property("mergeDuplicates")?,
    remove_empty: options.get_named_property("removeEmpty")?,
  };
  // Only timings and the next request cross this boundary. Consumers read the
  // current graph through the compilation they already have in this hook.
  let on_trial: CompilerScopedTsFnHandle<Value, Promise<Option<Value>>> =
    options.get_named_property("onTrial")?;
  Ok(Box::new(RsdoctorOptimizationPlugin::new(
    template,
    Box::new(move |_, time| {
      let callback = on_trial.clone();
      Box::pin(async move {
        let next = callback
          .call_with_promise(json!({
            "restore": time.restore,
            "treeShaking": time.dependencies,
            "buildChunkGraph": time.graph,
            "optimizeChunks": time.chunks,
          }))
          .await?;
        next
          .map(|value| {
            let request: Request = serde_json::from_value(value)
              .map_err(|err| error!("Invalid Rsdoctor trial: {err}"))?;
            Ok(Trial {
              pure: request.pure,
              min_size: request.min_size,
            })
          })
          .transpose()
      })
    }),
  )))
}
