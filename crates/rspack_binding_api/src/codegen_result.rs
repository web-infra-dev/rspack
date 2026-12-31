use napi_derive::napi;
use rspack_core::{CodeGenerationResult, CodeGenerationResults, RuntimeKeyMap};
use rustc_hash::FxHashMap as HashMap;

#[napi(object)]
#[derive(Debug)]
pub struct JsCodegenerationResults {
  #[napi(ts_type = "Record<string, Record<string, JsCodegenerationResult>>")]
  pub map: HashMap<String, RuntimeKeyMap<JsCodegenerationResult>>,
}

#[napi(object)]
#[derive(Debug)]
pub struct JsCodegenerationResult {
  pub sources: HashMap<String, String>,
}

impl From<&CodeGenerationResult> for JsCodegenerationResult {
  fn from(result: &CodeGenerationResult) -> Self {
    Self {
      sources: result
        .sources()
        .iter()
        .map(|(source_type, source)| {
          (
            source_type.to_string(),
            source.source().into_string_lossy().into_owned(),
          )
        })
        .collect::<HashMap<String, String>>(),
    }
  }
}

impl From<&CodeGenerationResults> for JsCodegenerationResults {
  fn from(results: &CodeGenerationResults) -> Self {
    let map = results.inner();

    Self {
      map: map
        .iter()
        .map(|(module_id, runtime_result_map)| {
          let mut runtime_map: RuntimeKeyMap<JsCodegenerationResult> = Default::default();
          for (runtime, value) in runtime_result_map.iter() {
            runtime_map.insert(
              results.runtime_names().display_key(runtime),
              value.as_ref().into(),
            );
          }

          (module_id.to_string(), runtime_map)
        })
        .collect(),
    }
  }
}
