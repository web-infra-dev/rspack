use std::sync::Arc;

use napi::{Env, JsValue, ValueType, bindgen_prelude::*};
use napi_derive::napi;
use rspack_core::{
  CodeFilter, Content, LoaderContext, LoaderDependencies, ModuleExecutorHandle, ModuleIdentifier,
  ResolverFactory, RunnerContext,
};
use rspack_error::ToStringResultToRspackResultExt;
use rspack_loader_runner::State as LoaderState;
use rspack_napi::ThreadsafeOneShotRef;
use rspack_tasks::within_compiler_context;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  compilation::JsExecuteModuleResult,
  compiler_scoped_tsfn::CompilerScopedTsFnManager,
  error::{ErrorCode, JsRspackDiagnostic, RspackError, RspackResultToNapiResultExt},
  filename::JsFilename,
  module::ModuleObject,
  options::raw_resolve::{
    RawResolveOptionsWithDependencyType, normalize_raw_resolve_options_with_dependency_type,
  },
  resolver::JsResolver,
  utils::{CallbackError, callbackify},
};

#[napi(object, object_from_js = false)]
pub struct JsLoaderDescriptor {
  pub loader: String,
  pub r#type: String,
  pub cache: bool,
  #[napi(ts_type = "string | RegExp")]
  pub code_filter: Option<Either<String, rspack_regex::RspackRegex>>,
  pub parallel: bool,
}

#[napi(object)]
pub struct JsLoaderItemState {
  pub data: serde_json::Value,
  pub normal_executed: bool,
  pub pitch_executed: bool,
  pub filter_matched: bool,
}

fn into_js_code_filter(value: &CodeFilter) -> Either<String, rspack_regex::RspackRegex> {
  match value {
    CodeFilter::String(value) => Either::A(value.clone()),
    CodeFilter::Regexp(value) => Either::B(value.clone()),
  }
}

impl From<&rspack_loader_runner::LoaderItem<RunnerContext>> for JsLoaderDescriptor {
  fn from(value: &rspack_loader_runner::LoaderItem<RunnerContext>) -> Self {
    Self {
      loader: value.request().to_string(),
      r#type: value.r#type().to_string(),
      cache: value.cache(),
      code_filter: value
        .filter()
        .and_then(|filter| filter.code().map(into_js_code_filter)),
      parallel: value.parallel(),
    }
  }
}

impl From<&rspack_loader_runner::LoaderItem<RunnerContext>> for JsLoaderItemState {
  fn from(value: &rspack_loader_runner::LoaderItem<RunnerContext>) -> Self {
    Self {
      data: value.data().clone(),
      normal_executed: value.normal_executed(),
      pitch_executed: value.pitch_executed(),
      filter_matched: value.filter_matched(),
    }
  }
}

impl<C> From<&Arc<dyn rspack_core::Loader<C>>> for JsLoaderDescriptor
where
  C: Send,
{
  fn from(loader: &Arc<dyn rspack_core::Loader<C>>) -> Self {
    let request = loader.request();

    if let Some((r#type, loader)) = request.split_once('|') {
      return Self {
        loader: loader.to_string(),
        r#type: r#type.to_string(),
        cache: false,
        code_filter: None,
        parallel: false,
      };
    }
    Self {
      loader: request.into_owned(),
      r#type: String::default(),
      cache: false,
      code_filter: None,
      parallel: false,
    }
  }
}

#[napi(string_enum)]
pub enum JsLoaderState {
  Pitching,
  Normal,
}

impl From<LoaderState> for JsLoaderState {
  fn from(value: LoaderState) -> Self {
    match value {
      LoaderState::Init | LoaderState::ProcessResource | LoaderState::Finished => {
        panic!("Unexpected loader runner state: {value:?}")
      }
      LoaderState::Pitching => JsLoaderState::Pitching,
      LoaderState::Normal => JsLoaderState::Normal,
    }
  }
}

#[napi(object)]
#[derive(Default)]
pub struct JsLoaderDependencies {
  pub file_dependencies: Vec<String>,
  pub context_dependencies: Vec<String>,
  pub missing_dependencies: Vec<String>,
  pub build_dependencies: Vec<String>,
}

impl From<&LoaderDependencies> for JsLoaderDependencies {
  fn from(value: &LoaderDependencies) -> Self {
    Self {
      file_dependencies: value
        .file
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect(),
      context_dependencies: value
        .context
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect(),
      missing_dependencies: value
        .missing
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect(),
      build_dependencies: value
        .build
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect(),
    }
  }
}

impl From<JsLoaderDependencies> for LoaderDependencies {
  fn from(value: JsLoaderDependencies) -> Self {
    Self {
      file: value
        .file_dependencies
        .iter()
        .map(String::as_str)
        .map(Into::into)
        .collect(),
      context: value
        .context_dependencies
        .iter()
        .map(String::as_str)
        .map(Into::into)
        .collect(),
      missing: value
        .missing_dependencies
        .iter()
        .map(String::as_str)
        .map(Into::into)
        .collect(),
      build: value
        .build_dependencies
        .iter()
        .map(String::as_str)
        .map(Into::into)
        .collect(),
    }
  }
}

#[napi]
pub struct JsLoaderContext {
  module_executor: Option<ModuleExecutorHandle>,
  resolver_factory: Arc<ResolverFactory>,
}

impl JsLoaderContext {
  pub fn new(
    module_executor: Option<ModuleExecutorHandle>,
    resolver_factory: Arc<ResolverFactory>,
  ) -> Self {
    Self {
      module_executor,
      resolver_factory,
    }
  }
}

#[napi]
impl JsLoaderContext {
  #[napi(ts_args_type = "options?: RawResolveOptionsWithDependencyType")]
  pub fn get_resolver(
    &self,
    raw: Option<RawResolveOptionsWithDependencyType>,
  ) -> napi::Result<JsResolver> {
    let options =
      normalize_raw_resolve_options_with_dependency_type(raw, false).to_napi_result()?;
    Ok(JsResolver::new(self.resolver_factory.get(options)))
  }
  #[allow(clippy::too_many_arguments)]
  #[napi(
    ts_args_type = "request: string, layer: string | undefined, publicPath: JsFilename | undefined, baseUri: string | undefined, originalModule: string, originalModuleContext: string | undefined | null, callback: (err?: Error | null, res?: JsExecuteModuleResult) => void"
  )]
  pub fn import_module<'a>(
    &self,
    env: &'a Env,
    request: String,
    layer: Option<String>,
    public_path: Option<Unknown<'a>>,
    base_uri: Option<String>,
    original_module: String,
    original_module_context: Option<String>,
    callback: Function<'static>,
  ) -> Result<(), ErrorCode> {
    let Some(handle) = self.module_executor.clone() else {
      return callbackify(
        callback,
        async move {
          Err::<JsExecuteModuleResult, CallbackError>(
            napi::Error::new(
              ErrorCode::Napi(napi::Status::GenericFailure),
              "Module executor is not available for this loader run",
            )
            .into(),
          )
        },
        None::<fn(&Env, &mut _)>,
      );
    };
    let (tsfn_manager, public_path) = if let Some(public_path) = public_path {
      let is_function = public_path
        .get_type()
        .map_err(|err| napi::Error::new(err.status.into(), err.reason))?
        == ValueType::Function;
      let tsfn_manager = is_function.then(CompilerScopedTsFnManager::new);
      let parse_public_path =
        || unsafe { JsFilename::from_napi_value(env.raw(), public_path.raw()) };
      let public_path = match &tsfn_manager {
        Some(tsfn_manager) => tsfn_manager.scope(parse_public_path),
        None => parse_public_path(),
      }
      .map_err(|err| napi::Error::new(err.status.into(), err.reason))?;
      (tsfn_manager, Some(public_path.into()))
    } else {
      (None, None)
    };
    let compiler_context = handle.compiler_context().clone();
    callbackify(
      callback,
      within_compiler_context(compiler_context, async move {
        let res = handle
          .import_module(
            request,
            layer,
            public_path,
            base_uri,
            original_module_context.map(rspack_core::Context::from),
            ModuleIdentifier::from(original_module),
          )
          .await
          .map_err(|error| CallbackError::from_diagnostic(error, false))?;

        Ok(
          JsExecuteModuleResult::try_from(res)
            .map_err(|err| napi::Error::new(err.status.into(), err.reason))?,
        )
      }),
      Some(move |_: &Env, _: &mut _| {
        drop(tsfn_manager);
      }),
    )
  }
}

#[napi(object, object_from_js = false)]
pub struct JsLoaderRunInputs {
  pub resource: String,
  #[napi(js_name = "_module", ts_type = "Module")]
  pub module: ModuleObject,
  #[napi(ts_type = "Readonly<boolean>")]
  pub hot: bool,
  pub loaders: Vec<JsLoaderDescriptor>,
  #[napi(ts_type = "Readonly<JsLoaderState>")]
  pub loader_state: JsLoaderState,
  pub loader_chain_start: u32,
  pub loader_chain_end: u32,
}

#[napi(object)]
pub struct JsLoaderRunState {
  /// Content maybe empty in pitching stage
  pub content: Either3<String, Buffer, Null>,
  #[napi(ts_type = "any")]
  pub additional_data: Option<ThreadsafeOneShotRef>,
  pub source_map: Option<Buffer>,
  pub cacheable: bool,
  pub dependencies: JsLoaderDependencies,
  pub added_dependencies: JsLoaderDependencies,
  pub removed_dependencies: JsLoaderDependencies,

  pub items: Vec<JsLoaderItemState>,
  pub loader_index: i32,
}

#[napi(object, object_to_js = false)]
pub struct JsLoaderRunEffects {
  pub error: Option<RspackError>,
  pub diagnostics: Option<Vec<JsRspackDiagnostic>>,
  pub parse_meta: Option<HashMap<String, String>>,
  pub loaders_without_pitch: Option<Vec<String>>,
}

#[napi(object, object_from_js = false)]
pub struct JsLoaderRunRequest {
  pub inputs: JsLoaderRunInputs,
  pub state: JsLoaderRunState,
  pub context: JsLoaderContext,
}

#[napi(object, object_to_js = false)]
pub struct JsLoaderRunResult {
  pub state: JsLoaderRunState,
  pub effects: JsLoaderRunEffects,
}

impl TryFrom<&mut LoaderContext<RunnerContext>> for JsLoaderRunRequest {
  type Error = rspack_error::Error;

  fn try_from(
    cx: &mut rspack_core::LoaderContext<RunnerContext>,
  ) -> std::result::Result<Self, Self::Error> {
    let content = match cx.take_content() {
      Some(Content::String(content)) => Either3::A(content),
      Some(Content::Buffer(content)) => Either3::B(content.into()),
      None => Either3::C(Null),
    };
    let additional_data = cx
      .take_additional_data()
      .and_then(|mut data| data.remove::<ThreadsafeOneShotRef>());

    let execution_span = cx.current_chain().unwrap_or(0..cx.loader_items.len());
    Ok(JsLoaderRunRequest {
      inputs: JsLoaderRunInputs {
        resource: cx.resource_data.resource().to_owned(),
        module: ModuleObject::with_mut(cx.context.module.as_mut(), cx.context.compiler_id),
        hot: cx.hot,
        loaders: cx.loader_items.iter().map(Into::into).collect(),
        loader_state: cx.state().into(),
        loader_chain_start: execution_span.start as u32,
        loader_chain_end: execution_span.end as u32,
      },
      state: JsLoaderRunState {
        content,
        additional_data,
        source_map: cx
          .source_map()
          .map(|v| v.to_json())
          .map(|v| v.into_bytes().into()),
        cacheable: cx.cacheable,
        dependencies: cx.dependencies().as_ref().into(),
        added_dependencies: cx.added_dependencies().into(),
        removed_dependencies: cx.removed_dependencies().into(),
        items: cx.loader_items.iter().map(Into::into).collect(),
        loader_index: cx.loader_index,
      },
      context: JsLoaderContext::new(
        cx.context.module_executor.clone(),
        cx.context.resolver_factory.clone(),
      ),
    })
  }
}
