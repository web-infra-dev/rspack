use oxc::{
  allocator::Allocator,
  codegen::{Codegen, CodegenOptions},
  diagnostics::{Diagnostics, OxcDiagnostic},
  parser::Parser,
  semantic::SemanticBuilder,
  span::SourceType,
  transformer::{JsxRuntime, TransformOptions, Transformer},
};
use rspack_native_loader_sdk::{Diagnostic, Loader, Output, Transform, register_loader};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Jsx {
  development: Option<bool>,
  runtime: Option<JsxRuntime>,
  import_source: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
  lang: Option<String>,
  jsx: Option<Jsx>,
  target: Option<String>,
}

struct OxcLoader {
  syntax: Option<SourceType>,
  jsx_in_js: bool,
  production: TransformOptions,
  development: TransformOptions,
}

fn diagnostic(error: &OxcDiagnostic) -> Diagnostic {
  Diagnostic {
    message: error.message.to_string(),
    span: error
      .labels
      .first()
      .map(|label| label.offset() as usize..(label.offset() + label.len()) as usize),
  }
}

fn check(diagnostics: &Diagnostics, input: &Transform<'_>) -> Result<(), Diagnostic> {
  for warning in diagnostics.warnings() {
    input.warn(diagnostic(warning));
  }
  if let Some(error) = diagnostics.errors().next() {
    return Err(diagnostic(error));
  }
  Ok(())
}

impl Loader for OxcLoader {
  fn new(json: &[u8]) -> Result<Self, Diagnostic> {
    let options: Options = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let syntax = match options.lang.as_deref() {
      None => None,
      Some("js") => Some(SourceType::mjs()),
      Some("jsx") => Some(SourceType::jsx()),
      Some("ts") => Some(SourceType::ts()),
      Some("tsx") => Some(SourceType::tsx()),
      Some(other) => return Err(format!("Unknown Oxc lang {other}").into()),
    };
    let mut production =
      TransformOptions::from_target(options.target.as_deref().unwrap_or("esnext"))?;
    let jsx_in_js = options.jsx.is_some();
    let jsx = options.jsx.unwrap_or_default();
    production.jsx.runtime = jsx.runtime.unwrap_or_default();
    production.jsx.import_source = jsx.import_source;
    production.jsx.development = jsx.development.unwrap_or(false);
    production.jsx.conform();
    let mut development = production.clone();
    development.jsx.development = jsx.development.unwrap_or(true);
    development.jsx.conform();
    Ok(Self {
      syntax,
      jsx_in_js,
      production,
      development,
    })
  }

  fn transform(&self, input: Transform<'_>) -> Result<Output, Diagnostic> {
    let syntax = match self.syntax {
      Some(syntax) => syntax,
      None if self.jsx_in_js && input.filename.ends_with(".js") => SourceType::jsx(),
      None => SourceType::from_path(input.filename).map_err(|e| e.to_string())?,
    };
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, input.source, syntax).parse();
    check(&parsed.diagnostics, &input)?;
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new()
      .with_check_syntax_error(true)
      .with_enum_eval(true)
      .build(&program);
    check(&semantic.diagnostics, &input)?;
    let options = if input.is_development() {
      &self.development
    } else {
      &self.production
    };
    let transformed = Transformer::new(&allocator, input.filename.as_ref(), options)
      .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    check(&transformed.diagnostics, &input)?;
    let generated = Codegen::new()
      .with_options(CodegenOptions {
        source_map_path: (input.source_map != 0).then(|| input.filename.into()),
        ..Default::default()
      })
      .build(&program);
    Ok(Output {
      code: generated.code,
      map: generated.map.map(|m| m.to_json_string()),
    })
  }
}

register_loader!(OxcLoader);
