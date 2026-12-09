use napi::bindgen_prelude::Either3;
use rspack_core::{
  AdditionalData, LoaderContext, LoaderExecutionKind, NormalModuleLoaderStartYielding,
  RunnerContext,
};
use rspack_error::{Result, ToStringResultToRspackResultExt, error};
use rspack_hook::plugin_hook;
use rspack_loader_runner::State as LoaderState;
use rustc_hash::FxHashMap as HashMap;
use tokio::sync::oneshot;

use super::{
  JsLoaderRspackPlugin, JsLoaderRspackPluginInner, JsLoaderRunRequest, JsLoaderRunResult,
  JsLoaderRunState, JsWorkerLoaderContext, context::SerializedLoaderData,
};
use crate::js_tasks::{JsTask, LoaderTask, dispatcher_for_owner};

impl JsLoaderRspackPlugin {
  async fn update_loaders_without_pitch(&self, list: Vec<String>) {
    let mut loaders_without_pitch = self.loaders_without_pitch.write().await;
    for path in list {
      loaders_without_pitch.insert(path);
    }
  }
}

fn is_parallel_js_loader(item: &rspack_loader_runner::LoaderItem<RunnerContext>) -> bool {
  !cfg!(target_family = "wasm")
    && item.execution_kind() == LoaderExecutionKind::JavaScript
    && item.parallel()
}

#[plugin_hook(NormalModuleLoaderStartYielding for JsLoaderRspackPlugin,tracing=false)]
pub(crate) async fn loader_yield(
  &self,
  loader_context: &mut LoaderContext<RunnerContext>,
) -> Result<()> {
  let chain = loader_context
    .current_chain()
    .expect("yield requires a current execution chain");
  debug_assert_eq!(
    chain.execution_kind(),
    Some(LoaderExecutionKind::JavaScript)
  );
  let chain_start = chain.start();
  let chain_end = chain.end();
  let is_pitching = loader_context.state() == LoaderState::Pitching;
  let current = loader_context.loader_index as usize;
  let is_parallel = is_parallel_js_loader(&loader_context.loader_items[current]);
  let execution_span = if is_pitching {
    let mut end = current + 1;
    while end < chain_end && is_parallel_js_loader(&loader_context.loader_items[end]) == is_parallel
    {
      end += 1;
    }
    current..end
  } else {
    let mut start = current;
    while start > chain_start
      && is_parallel_js_loader(&loader_context.loader_items[start - 1]) == is_parallel
    {
      start -= 1;
    }
    start..(current + 1)
  };
  // Skip a JavaScript execution span when no remaining loader needs pitching.
  if is_pitching {
    let loaders_without_pitch = self.loaders_without_pitch.read().await;
    let needs_pitch = loader_context.loader_items[current..execution_span.end]
      .iter()
      .any(|loader| {
        !loader.pitch_executed() && !loaders_without_pitch.contains(loader.path().as_str())
      });
    if !needs_pitch {
      for loader in &mut loader_context.loader_items[current..execution_span.end] {
        loader.set_pitch_executed();
      }
      loader_context.loader_index = execution_span.end as i32;
      return Ok(());
    }
  }

  let JsLoaderRunResult {
    mut state,
    mut effects,
  } = if is_parallel {
    for item in &loader_context.loader_items[execution_span.clone()] {
      if let Some(Err(err)) = item
        .metadata()
        .and_then(|metadata| metadata.serialized_options.as_ref())
      {
        return Err(error!("{err}"));
      }
    }
    let compiler_loader_options = match self.compiler_loader_options.as_ref() {
      Some(Ok(bytes)) => Some(bytes.as_ref()),
      Some(Err(err)) => return Err(error!("{err}")),
      None => None,
    };
    let owner = self
      .pool_owner
      .get()
      .copied()
      .ok_or_else(|| error!("No parallel loader workers are available"))?;
    let dispatcher = dispatcher_for_owner(owner)
      .ok_or_else(|| error!("No parallel loader workers are available"))?;
    let resolver_factory = loader_context.context.resolver_factory.clone();
    let module_executor = loader_context.context.module_executor.clone();
    let context = JsWorkerLoaderContext::from_runner_context(
      &loader_context.context,
      self.compiler_thread_id,
      compiler_loader_options,
      self.experiments_css,
    );
    let request =
      JsLoaderRunRequest::try_from_loader_context(loader_context, execution_span, true, true)?;
    let (result, reply) = oneshot::channel();
    dispatcher.dispatch_worker(JsTask::Loader(LoaderTask {
      request,
      context,
      resolver_factory,
      module_executor,
      result,
    }));
    reply
      .await
      .map_err(|_| error!("Parallel loader task was cancelled"))??
  } else {
    let needs_serialization = loader_context.loader_items[..execution_span.start]
      .iter()
      .any(is_parallel_js_loader);
    let runner = self.runner.lock().expect("should get lock").clone();
    let runner = runner
      .get_or_try_init(|| async {
        #[allow(clippy::unwrap_used)]
        let compiler_id = self.compiler_id.get().unwrap();
        self.runner_getter.call(compiler_id).await
      })
      .await
      .to_rspack_result()?;
    let request = JsLoaderRunRequest::try_from_loader_context(
      loader_context,
      execution_span,
      false,
      needs_serialization,
    )?;
    runner
      .call_async(request)
      .await
      .to_rspack_result()?
      .await
      .to_rspack_result()?
  };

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
