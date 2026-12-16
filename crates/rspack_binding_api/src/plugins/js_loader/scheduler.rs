use napi::bindgen_prelude::Either3;
use rspack_core::{AdditionalData, LoaderContext, NormalModuleLoaderStartYielding, RunnerContext};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rspack_hook::plugin_hook;
use rspack_loader_runner::State as LoaderState;
use rustc_hash::FxHashMap as HashMap;

use super::{
  JsLoaderRspackPlugin, JsLoaderRspackPluginInner, JsLoaderRunRequest, JsLoaderRunResult,
  JsLoaderRunState, context::SerializedLoaderData,
};

impl JsLoaderRspackPlugin {
  async fn update_loaders_without_pitch(&self, list: Vec<String>) {
    let mut loaders_without_pitch = self.loaders_without_pitch.write().await;
    for path in list {
      loaders_without_pitch.insert(path);
    }
  }

  async fn run_loader(&self, request: JsLoaderRunRequest) -> Result<JsLoaderRunResult> {
    let runner = self.runner.lock().expect("should get lock").clone();
    let runner = runner
      .get_or_try_init(|| async {
        #[allow(clippy::unwrap_used)]
        let compiler_id = self.compiler_id.get().unwrap();
        self.runner_getter.call(compiler_id).await
      })
      .await
      .to_rspack_result()?;

    runner
      .call_async(request)
      .await
      .to_rspack_result()?
      .await
      .to_rspack_result()
  }
}

#[plugin_hook(NormalModuleLoaderStartYielding for JsLoaderRspackPlugin,tracing=false)]
pub(crate) async fn loader_yield(
  &self,
  loader_context: &mut LoaderContext<RunnerContext>,
) -> Result<()> {
  let is_pitching = loader_context.state() == LoaderState::Pitching;
  // Skip a JavaScript execution span when no remaining loader needs pitching.
  if is_pitching {
    let loaders_without_pitch = self.loaders_without_pitch.read().await;
    let end = loader_context
      .current_chain()
      .expect("pitching requires a current execution chain")
      .end;
    let start = loader_context.loader_index as usize;
    let needs_pitch = loader_context.loader_items[start..end]
      .iter()
      .any(|loader| {
        !loader.pitch_executed() && !loaders_without_pitch.contains(loader.path().as_str())
      });
    if !needs_pitch {
      for loader in &mut loader_context.loader_items[start..end] {
        loader.set_pitch_executed();
      }
      loader_context.loader_index = end as i32;
      return Ok(());
    }
  }

  let chain = loader_context
    .current_chain()
    .expect("yield requires a current execution chain");
  let request = JsLoaderRunRequest::try_from_loader_context(loader_context, chain, None, false)?;
  let JsLoaderRunResult {
    mut state,
    mut effects,
  } = self.run_loader(request).await?;

  // Own returned additionalData references before checking errors so they drop cleanly.
  let additional_data = {
    let mut additional = AdditionalData::default();
    if let Some(reference) = state.additional_data.take() {
      additional.insert(reference);
    }
    if let Some(bytes) = state.additional_data_serialized.take() {
      additional.insert(SerializedLoaderData(bytes.to_vec()));
    }
    (!additional.is_empty()).then_some(additional)
  };

  loader_context.cacheable = state.cacheable;
  loader_context.replace_dependencies(
    std::mem::take(&mut state.dependencies).into(),
    std::mem::take(&mut state.added_dependencies).into(),
    std::mem::take(&mut state.removed_dependencies).into(),
  );
  for diagnostic in effects.diagnostics.take().into_iter().flatten() {
    loader_context.emit_diagnostic(diagnostic.into());
  }

  if let Some(error) = effects.error {
    if let Some(diagnostic) = error.rust_diagnostic.as_ref() {
      return Err(diagnostic.error.clone());
    }
    return Err(error.with_parent_error_name("ModuleBuildError").into());
  }

  apply_successful_run(loader_context, state, additional_data, effects.parse_meta)?;

  if is_pitching
    && let Some(list) = effects.loaders_without_pitch
    && !list.is_empty()
  {
    self.update_loaders_without_pitch(list).await;
  }

  Ok(())
}

pub(crate) fn apply_successful_run(
  to: &mut LoaderContext<RunnerContext>,
  mut from: JsLoaderRunState,
  additional_data: Option<AdditionalData>,
  parse_meta: Option<HashMap<String, String>>,
) -> Result<()> {
  let content = match from.content {
    Either3::A(content) => Some(rspack_core::Content::String(content)),
    Either3::B(content) => Some(rspack_core::Content::Buffer(content.into())),
    Either3::C(_) => None,
  };
  let source_map = from
    .source_map
    .map(|buffer| rspack_core::rspack_sources::SourceMap::from_bytes(buffer.into()))
    .transpose()
    .to_rspack_result()?;
  to.__finish_with((content, source_map, additional_data));

  // update loader status
  to.loader_items = to
    .loader_items
    .drain(..)
    .zip(from.items.drain(..))
    .map(|(mut to, from)| {
      if from.normal_executed {
        to.set_normal_executed()
      }
      if from.pitch_executed {
        to.set_pitch_executed()
      }
      if from.filter_matched {
        to.set_filter_matched();
      }
      to.set_data(from.data);
      // JS loader should always be considered as finished
      to.set_finish_called();
      to
    })
    .collect();
  to.loader_index = from.loader_index;
  to.parse_meta.extend(
    parse_meta
      .into_iter()
      .flatten()
      .map(|(k, v)| (k, Box::new(v) as _)),
  );

  Ok(())
}
