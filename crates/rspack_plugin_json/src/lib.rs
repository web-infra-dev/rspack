use std::borrow::Cow;

use cow_utils::CowUtils;
use json::{
  Error::{
    ExceededDepthLimit, FailedUtf8Parsing, UnexpectedCharacter, UnexpectedEndOfJson, WrongType,
  },
  JsonValue,
  number::Number,
  object::Object,
};
use rspack_core::{
  BoxDependency, BoxModule, BuildMetaDefaultObject, BuildMetaExportsType, ChunkGraph,
  ConcatenationBailout, ExportInfoData, ExportsInfoArtifact, ExportsInfoData, GenerateContext,
  GeneratorOptions, Module, ModuleArgument, ModuleExt, ModuleFactoryCreateData, ModuleGraph,
  ModuleType, NAMESPACE_OBJECT_EXPORT, NormalModule, NormalModuleCreateData,
  NormalModuleFactoryCreateModuleClass, ParseOption, ParserAndGenerator, ParserOptions, Plugin,
  RuntimeSpec, SourceType, UsageState, UsedNameItem,
  diagnostics::ModuleParseError,
  rspack_sources::{BoxSource, RawStringSource, Source, SourceExt},
};
use rspack_error::{Error, IntoTWithDiagnosticArray, Result, TWithDiagnosticArray, error};
use rspack_util::{itoa, location::byte_line_column_to_offset};

use crate::json_exports_dependency::JsonExportsDependency;

mod json_exports_dependency;
mod utils;

#[derive(Debug)]
struct JsonParserAndGenerator {
  pub exports_depth: u32,
  pub json_parse: bool,
}

#[async_trait::async_trait]
impl ParserAndGenerator for JsonParserAndGenerator {
  fn source_types(&self, _module: &dyn Module, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::JavaScript]
  }

  fn size(&self, module: &dyn Module, _source_type: Option<&SourceType>) -> f64 {
    module
      .build_info()
      .json_data
      .as_ref()
      .map_or(0.0, |data| data.dump().len() as f64)
  }

  async fn parse<'a>(
    &mut self,
    parse_context: rspack_core::ParseContext<'a>,
  ) -> Result<TWithDiagnosticArray<rspack_core::ParseResult>> {
    let rspack_core::ParseContext {
      source: box_source,
      build_info,
      build_meta,
      loaders,
      module_parser_options,
      ..
    } = parse_context;
    let source = box_source.source().into_string_lossy();
    let strip_bom_source = source.strip_prefix('\u{feff}');
    let need_strip_bom = strip_bom_source.is_some();
    let strip_bom_source = strip_bom_source.unwrap_or(&source);

    // If there is a custom parse, execute it to obtain the returned string.
    let parse_result_str = if let Some(p) = module_parser_options.and_then(|p| p.get_json()) {
      match &p.parse {
        ParseOption::Func(f) => {
          let parse_result = f(strip_bom_source.to_string()).await;
          parse_result.ok()
        }
        _ => None,
      }
    } else {
      None
    };

    let parse_result = json::parse(parse_result_str.as_deref().unwrap_or(strip_bom_source))
      .map_err(|e| {
        match e {
          UnexpectedCharacter { ch, line, column } => {
            let line_offset = byte_line_column_to_offset(source.as_ref(), line, 0)
              .expect("Failed to convert line number to byte offset in JSON source");
            let start_offset = source[line_offset..]
              .chars()
              .take(column)
              .fold(line_offset, |acc, cur| acc + cur.len_utf8());
            let start_offset = if need_strip_bom {
              start_offset + 1
            } else {
              start_offset
            };
            Error::from_string(
              Some(source.into_owned()),
              // one character offset
              start_offset,
              start_offset + 1,
              "JSON parse error".to_string(),
              format!("Unexpected character {ch}"),
            )
          }
          ExceededDepthLimit | WrongType(_) | FailedUtf8Parsing => error!("{}", e),
          UnexpectedEndOfJson => {
            // End offset of json file
            let length = source.len();
            let offset = if length > 0 { length - 1 } else { length };
            Error::from_string(
              Some(source.into_owned()),
              offset,
              offset,
              "JSON parse error".to_string(),
              format!("{e}"),
            )
          }
        }
      });

    let data = match parse_result {
      Ok(data) => data,
      Err(err) => {
        return Ok(
          rspack_core::ParseResult {
            presentational_dependencies: vec![],
            dependencies: vec![],
            blocks: vec![],
            code_generation_dependencies: vec![],
            source: box_source,
            side_effects_bailout: None,
          }
          .with_diagnostic(vec![
            Error::from(ModuleParseError::new(err, loaders)).into(),
          ]),
        );
      }
    };

    let is_default_object = data.is_object() || data.is_array();
    build_info.json_data = Some(data);
    build_info.strict = true;
    build_meta.set_exports_type(BuildMetaExportsType::Default);
    build_meta.set_default_object(if is_default_object {
      BuildMetaDefaultObject::RedirectWarn
    } else {
      BuildMetaDefaultObject::False
    });

    Ok(
      rspack_core::ParseResult {
        presentational_dependencies: vec![],
        dependencies: vec![BoxDependency::new(JsonExportsDependency::new(
          self.exports_depth,
        ))],
        blocks: vec![],
        code_generation_dependencies: vec![],
        source: box_source,
        side_effects_bailout: None,
      }
      .with_diagnostic(vec![]),
    )
  }

  // Safety: `ast_and_source` is available in code generation.
  #[allow(clippy::unwrap_in_result)]
  async fn generate(
    &self,
    _source: &BoxSource,
    module: &dyn rspack_core::Module,
    generate_context: &mut GenerateContext,
  ) -> Result<BoxSource> {
    let GenerateContext {
      compilation,
      runtime,
      concatenation_scope,
      ..
    } = generate_context;
    match generate_context.requested_source_type {
      SourceType::JavaScript => {
        let build_info = module.build_info();
        let json_data = build_info
          .json_data
          .as_ref()
          .expect("should have json data");
        let exports_info = compilation
          .exports_info_artifact
          .get_exports_info_data(&module.identifier());

        let final_json = create_object_for_exports_info(
          json_data,
          exports_info,
          *runtime,
          &compilation.exports_info_artifact,
        );
        let is_js_object = final_json.is_object() || final_json.is_array();
        let final_json_string = final_json.dump();
        let json_str = utils::escape_json(&final_json_string);
        let (declaration, name, assignment) = if let Some(scope) = concatenation_scope {
          scope.register_namespace_export(NAMESPACE_OBJECT_EXPORT);
          ("var ", NAMESPACE_OBJECT_EXPORT, " = ")
        } else {
          (
            "",
            generate_context
              .runtime_template
              .render_module_argument(ModuleArgument::Module),
            ".exports = ",
          )
        };
        let content = if self.json_parse && is_js_object && json_str.len() > 20 {
          let prefix = "/*#__PURE__*/JSON.parse('";
          let suffix = "')";
          let bytes = json_str.as_bytes();
          let escapes =
            memchr::memchr_iter(b'\\', bytes).count() + memchr::memchr_iter(b'\'', bytes).count();
          let mut content = String::with_capacity(
            declaration.len()
              + name.len()
              + assignment.len()
              + prefix.len()
              + json_str.len()
              + escapes
              + suffix.len(),
          );
          content.extend([declaration, name, assignment, prefix]);
          let mut start = 0;
          for pos in memchr::memchr2_iter(b'\\', b'\'', bytes) {
            content.push_str(&json_str[start..pos]);
            content.push('\\');
            start = pos;
          }
          content.push_str(&json_str[start..]);
          content.push_str(suffix);
          content
        } else {
          [
            declaration,
            name,
            assignment,
            json_str
              .cow_replace("\"__proto__\":", "[\"__proto__\"]:")
              .as_ref(),
          ]
          .concat()
        };
        Ok(RawStringSource::from(content).boxed())
      }
      _ => panic!(
        "Unsupported source type: {:?}",
        generate_context.requested_source_type
      ),
    }
  }

  fn get_concatenation_bailout_reason(
    &self,
    _module: &dyn Module,
    _mg: &ModuleGraph,
    _cg: &ChunkGraph,
  ) -> Option<ConcatenationBailout> {
    None
  }
}

#[derive(Debug)]
pub struct JsonPlugin;

impl NormalModuleFactoryCreateModuleClass for JsonPlugin {
  fn run(
    &self,
    create_data: &mut Option<NormalModuleCreateData>,
    _resolve_data: &ModuleFactoryCreateData,
  ) -> Result<Option<BoxModule>> {
    let Some(data) = create_data.take_if(|data| data.module_type == ModuleType::Json) else {
      return Ok(None);
    };
    let id = NormalModule::create_identifier(&data, &[]);
    Ok(Some(NormalModule::new(id, data).boxed()))
  }
}

impl Plugin for JsonPlugin {
  fn name(&self) -> &'static str {
    "json"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .create_module_class
      .tap(JsonPlugin);
    ctx.register_parser_and_generator_builder(
      ModuleType::Json,
      Box::new(|parser_options, generator_options| {
        let p = parser_options
          .and_then(ParserOptions::get_json)
          .expect("should have JsonParserOptions");

        let g = generator_options
          .and_then(GeneratorOptions::get_json)
          .expect("should have JsonGeneratorOptions");

        Box::new(JsonParserAndGenerator {
          exports_depth: p.exports_depth.expect("should have exports_depth"),
          json_parse: g.json_parse.expect("should have json_parse"),
        })
      }),
    );

    Ok(())
  }
}

/// Borrow the input when it is used as a whole. Only materialize retained
/// properties when export usage allows pruning or renaming them.
pub fn create_object_for_exports_info<'a>(
  data: &'a JsonValue,
  exports_info: &ExportsInfoData,
  runtime: Option<&RuntimeSpec>,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Cow<'a, JsonValue> {
  if exports_info.other_exports_info().get_used(runtime) != UsageState::Unused {
    return Cow::Borrowed(data);
  }

  let used_value = |value: &JsonValue, export_info: &ExportInfoData, used: UsageState| {
    if used == UsageState::OnlyPropertiesUsed
      && let Some(nested) = export_info.exports_info()
    {
      create_object_for_exports_info(
        value,
        nested.as_data(exports_info_artifact),
        runtime,
        exports_info_artifact,
      )
      .into_owned()
    } else {
      value.clone()
    }
  };

  match data {
    JsonValue::Object(obj) => {
      let mut result = Object::new();
      for (key, value) in obj.iter() {
        let name = key.into();
        let export_info = exports_info.get_read_only_export_info(&name);
        let used = export_info.get_used(runtime);
        if used == UsageState::Unused {
          continue;
        }
        let UsedNameItem::Str(used_name) = export_info
          .get_used_name(Some(&name), runtime)
          .expect("should have used name")
        else {
          continue;
        };
        result.insert(&used_name, used_value(value, export_info, used));
      }
      Cow::Owned(JsonValue::Object(result))
    }
    JsonValue::Array(arr) => {
      let mut max_used_index = 0;
      let mut result = arr
        .iter()
        .enumerate()
        .map(|(i, item)| {
          let mut i_buffer = itoa::Buffer::new();
          let i_str = i_buffer.format(i);
          let export_info = exports_info.get_read_only_export_info(&i_str.into());
          let used = export_info.get_used(runtime);
          if used == UsageState::Unused {
            return JsonValue::Number(Number::from(0));
          }
          max_used_index = i;
          used_value(item, export_info, used)
        })
        .collect::<Vec<_>>();
      if exports_info
        .get_read_only_export_info(&"length".into())
        .get_used(runtime)
        == UsageState::Unused
      {
        result.truncate(max_used_index + 1);
      }
      Cow::Owned(JsonValue::Array(result))
    }
    _ => Cow::Borrowed(data),
  }
}
