use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use rspack_collections::Identifiable;
use rspack_core::{
  CodeFilter, Content, JavaScriptExecutionMode, LoaderContext, LoaderDependencies, RunnerContext,
};
use rspack_error::{ToStringResultToRspackResultExt, error};
use rspack_loader_runner::State as LoaderState;
use rspack_napi::ThreadsafeOneShotRef;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  error::{JsRspackDiagnostic, RspackError},
  module::ModuleObject,
  module_bridge::ModuleAccess,
};

#[napi(object)]
pub struct JsLoaderItem {
  pub loader: String,
  pub r#type: String,
  pub cache: bool,

  // data
  pub data: serde_json::Value,

  // status
  pub normal_executed: bool,
  pub pitch_executed: bool,

  #[napi(ts_type = "string | RegExp")]
  pub code_filter: Option<Either<String, rspack_regex::RspackRegex>>,
  pub filter_matched: bool,

  pub no_pitch: bool,
}

fn into_js_code_filter(value: &CodeFilter) -> Either<String, rspack_regex::RspackRegex> {
  match value {
    CodeFilter::String(value) => Either::A(value.clone()),
    CodeFilter::Regexp(value) => Either::B(value.clone()),
  }
}

impl From<&rspack_loader_runner::LoaderItem<RunnerContext>> for JsLoaderItem {
  fn from(value: &rspack_loader_runner::LoaderItem<RunnerContext>) -> Self {
    JsLoaderItem {
      loader: value.request().to_string(),
      r#type: value.r#type().to_string(),
      cache: value.cache(),

      data: value.data().clone(),
      normal_executed: value.normal_executed(),
      pitch_executed: value.pitch_executed(),
      code_filter: value
        .filter()
        .and_then(|filter| filter.code().map(into_js_code_filter)),
      filter_matched: value.filter_matched(),

      no_pitch: false,
    }
  }
}

impl<C> From<&Arc<dyn rspack_core::Loader<C>>> for JsLoaderItem
where
  C: Send,
{
  fn from(loader: &Arc<dyn rspack_core::Loader<C>>) -> Self {
    let identifier = loader.identifier();

    if let Some((r#type, ident)) = identifier.split_once('|') {
      return Self {
        loader: ident.to_string(),
        data: serde_json::Value::Null,
        r#type: r#type.to_string(),
        cache: false,
        pitch_executed: false,
        normal_executed: false,
        code_filter: None,
        filter_matched: false,
        no_pitch: false,
      };
    }
    Self {
      loader: identifier.to_string(),
      data: serde_json::Value::Null,
      r#type: String::default(),
      cache: false,
      pitch_executed: false,
      normal_executed: false,
      code_filter: None,
      filter_matched: false,
      no_pitch: false,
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
#[derive(Clone, Default)]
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
        .map(|path| path.to_string_lossy().into_owned())
        .collect(),
      context_dependencies: value
        .context
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect(),
      missing_dependencies: value
        .missing
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect(),
      build_dependencies: value
        .build
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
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

#[napi(object)]
pub struct JsLoaderContext {
  pub resource: String,
  pub compilation_id: u32,
  #[napi(ts_type = "Readonly<boolean>")]
  pub hot: bool,

  /// Content maybe empty in pitching stage
  pub content: Either3<String, Buffer, Null>,
  #[napi(ts_type = "any")]
  pub additional_data: Option<ThreadsafeOneShotRef>,
  pub additional_data_serialized: Option<Buffer>,
  pub additional_data_needs_serialization: bool,
  #[napi(js_name = "__internal__parseMeta")]
  pub parse_meta: HashMap<String, String>,
  pub source_map: Option<Buffer>,
  pub cacheable: bool,
  pub dependencies: JsLoaderDependencies,
  pub added_dependencies: JsLoaderDependencies,
  pub removed_dependencies: JsLoaderDependencies,

  pub loader_items: Vec<JsLoaderItem>,
  pub loader_index: i32,
  #[napi(ts_type = "Readonly<JsLoaderState>")]
  pub loader_state: JsLoaderState,
  pub loader_chain_start: u32,
  pub loader_chain_end: u32,
  #[napi(js_name = "__internal__error")]
  pub error: Option<RspackError>,
  #[napi(js_name = "__internal__diagnostics")]
  pub diagnostics: Option<Vec<JsRspackDiagnostic>>,
  #[napi(js_name = "_module", ts_type = "Module")]
  pub module: Option<ModuleObject>,
}

/// V8 bytes owned by the native loader context, independent of any JS env.
pub(super) struct SerializedLoaderData(pub Vec<u8>);

impl JsLoaderContext {
  pub(super) fn from_loader_context(
    cx: &mut LoaderContext<RunnerContext>,
    mode: JavaScriptExecutionMode,
    needs_serialization: bool,
  ) -> rspack_error::Result<Self> {
    let (additional_data, additional_data_serialized) = match mode {
      JavaScriptExecutionMode::Strict => {
        cx.take_additional_data();
        (None, None)
      }
      JavaScriptExecutionMode::Main => {
        let mut data = cx.take_additional_data();
        match data
          .as_mut()
          .and_then(|data| data.remove::<ThreadsafeOneShotRef>())
        {
          Some(reference) => (Some(reference), None),
          None => (
            None,
            data
              .as_mut()
              .and_then(|data| data.remove::<SerializedLoaderData>())
              .map(|data| Buffer::from(data.0)),
          ),
        }
      }
      JavaScriptExecutionMode::Parallel => {
        let mut data = cx.take_additional_data();
        let serialized = data
          .as_mut()
          .and_then(|data| data.remove::<SerializedLoaderData>())
          .map(|data| Buffer::from(data.0));
        let has_reference = data
          .as_mut()
          .and_then(|data| data.remove::<ThreadsafeOneShotRef>())
          .is_some();
        match serialized {
          Some(serialized) => (None, Some(serialized)),
          None if has_reference => {
            return Err(error!(
              "Failed to transfer loader additionalData to a parallel loader: the value is not structured-cloneable"
            ));
          }
          None => (None, None),
        }
      }
    };

    let execution_span = cx
      .current_chain()
      .map_or(0..cx.loader_items.len(), |chain| chain.start()..chain.end());
    Ok(JsLoaderContext {
      resource: cx.resource_data.resource().to_owned(),
      compilation_id: cx.context.compilation_id.0,
      hot: cx.hot,
      content: match cx.take_content() {
        Some(Content::String(content)) => Either3::A(content),
        Some(Content::Buffer(content)) => Either3::B(content.into()),
        None => Either3::C(Null),
      },
      // Since js side only set parse meta, and can't read it, so we can use Default here to only bring the
      // set values from js side to rust side.
      parse_meta: Default::default(),
      additional_data,
      additional_data_serialized,
      additional_data_needs_serialization: needs_serialization,
      source_map: cx
        .source_map()
        .map(|v| v.to_json())
        .map(|v| v.into_bytes().into()),
      cacheable: cx.cacheable,
      dependencies: cx.dependencies().as_ref().into(),
      added_dependencies: cx.added_dependencies().into(),
      removed_dependencies: cx.removed_dependencies().into(),

      loader_items: cx.loader_items.iter().map(Into::into).collect(),
      loader_index: cx.loader_index,
      loader_state: cx.state().into(),
      error: None,
      diagnostics: None,
      loader_chain_start: execution_span.start as u32,
      loader_chain_end: execution_span.end as u32,
      module: {
        let native = &mut cx.context;
        Some(
          ModuleObject::with_mut(native.module.as_mut(), native.compiler_id)
            .with_loader_context(native.options.context.clone(), native.compilation_id),
        )
      },
    })
  }

  pub(crate) fn into_jsobject(
    mut self,
    env: &Env,
  ) -> napi::Result<(Object<'_>, Option<ModuleAccess>)> {
    let module = self
      .module
      .take()
      .ok_or_else(|| Error::from_reason("Loader context has no Module"))?;
    let mut context = Object::from_raw(env.raw(), unsafe { Self::to_napi_value(env.raw(), self)? });
    let (module, access) = module.into_jsobject(env)?;
    context.set_named_property("_module", module)?;
    Ok((context, access))
  }
}
