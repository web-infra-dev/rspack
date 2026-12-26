use std::sync::Arc;

use cow_utils::CowUtils;
use cssparser::{Parser, ParserInput};
use lightningcss::{
  media_query::MediaList,
  stylesheet::{PrinterOptions, StyleAttribute, StyleSheet},
  targets::{Features, Targets},
  traits::ToCss,
};
use rspack_core::Compilation;
use rspack_error::{
  IntoTWithDiagnosticArray, Result, TWithDiagnosticArray, ToStringResultToRspackResultExt,
};
use rspack_plugin_lightning_css_minimizer::{minify_stylesheet, print_stylesheet};
use rspack_util::SpanExt;
use swc_core::common::{
  DUMMY_SP, FileName, FilePathMapping, GLOBALS, SourceFile, SourceMap, sync::Lrc,
};
use swc_html::{
  ast::{Child, Document, DocumentFragment, DocumentMode, Element, Namespace},
  codegen::{
    CodeGenerator, CodegenConfig, Emit,
    writer::basic::{BasicHtmlWriter, BasicHtmlWriterConfig},
  },
  parser::{
    error::Error, parse_file_as_document, parse_file_as_document_fragment, parser::ParserConfig,
  },
  visit::{VisitMut, VisitMutWith},
};
use swc_html_minifier::{
  CssMinificationMode, MinifyCss, minify_document_fragment_with_custom_css_minifier,
  minify_document_with_custom_css_minifier,
  option::{MinifyCssOption, MinifyOptions},
};

use crate::config::HtmlRspackPluginOptions;

#[derive(Debug)]
pub enum CompiledDocument {
  Document(Document),
  DocumentWithoutDoctype(Document),
  DocumentFragment(DocumentFragment),
}

impl CompiledDocument {
  pub fn visit_mut_with<V: VisitMut>(&mut self, visitor: &mut V) {
    match self {
      CompiledDocument::Document(ast) => ast.visit_mut_with(visitor),
      CompiledDocument::DocumentWithoutDoctype(ast) => ast.visit_mut_with(visitor),
      CompiledDocument::DocumentFragment(ast) => ast.visit_mut_with(visitor),
    }
  }

  pub fn emit_to_codegen(
    &self,
    codegen: &mut CodeGenerator<'_, BasicHtmlWriter<'_, &mut String>>,
  ) -> Result<()> {
    match self {
      CompiledDocument::Document(ast) => codegen.emit(ast).to_rspack_result(),
      CompiledDocument::DocumentWithoutDoctype(ast) => codegen.emit(ast).to_rspack_result(),
      CompiledDocument::DocumentFragment(ast) => codegen.emit(ast).to_rspack_result(),
    }
  }
}

pub struct HtmlCompiler<'a> {
  config: &'a HtmlRspackPluginOptions,
}

impl<'a> HtmlCompiler<'a> {
  pub fn new(config: &'a HtmlRspackPluginOptions) -> Self {
    Self { config }
  }

  pub fn parse_file(
    &self,
    path: &str,
    source: String,
  ) -> Result<TWithDiagnosticArray<CompiledDocument>> {
    let cm = Lrc::new(SourceMap::new(FilePathMapping::empty()));
    let doc = source.trim_start().cow_to_ascii_lowercase();
    // Comments and whitespace are allowed before the doctype, e.g.
    // `<!-- comment --><!DOCTYPE html>` is a valid document, so they are skipped when
    // detecting the doctype and the root element.
    let doc_content = skip_leading_whitespace_and_comments(&doc);
    let has_doctype = doc_content.starts_with("<!doctype");
    let is_document = has_doctype
      || source.is_empty()
      || doc_content.starts_with("<html")
      || (doc.contains("<body") && doc.contains("</body>"))
      || (doc.contains("<head") && doc.contains("</head>"));
    let fm = cm.new_source_file(
      Arc::new(FileName::Custom(path.to_string())),
      if is_document && !has_doctype {
        format!("<!DOCTYPE html>{source}")
      } else {
        source
      },
    );

    let mut errors = vec![];

    if is_document {
      let document = parse_file_as_document(fm.as_ref(), ParserConfig::default(), &mut errors);
      let diagnostics: Vec<rspack_error::Diagnostic> = errors
        .into_iter()
        .flat_map(|error| vec![html_parse_error_to_traceable_error(error, &fm).into()])
        .collect();
      document
        .map(|doc| {
          if has_doctype {
            CompiledDocument::Document(doc).with_diagnostic(diagnostics)
          } else {
            CompiledDocument::DocumentWithoutDoctype(doc).with_diagnostic(diagnostics)
          }
        })
        .map_err(|e| html_parse_error_to_traceable_error(e, &fm))
    } else {
      let context_element = create_html_content_element();
      let document_fragment = parse_file_as_document_fragment(
        fm.as_ref(),
        &context_element,
        DocumentMode::Quirks,
        None,
        ParserConfig::default(),
        &mut errors,
      );
      let diagnostics: Vec<rspack_error::Diagnostic> = errors
        .into_iter()
        .flat_map(|error| vec![html_parse_error_to_traceable_error(error, &fm).into()])
        .collect();
      document_fragment
        .map(|doc| CompiledDocument::DocumentFragment(doc).with_diagnostic(diagnostics))
        .map_err(|e| html_parse_error_to_traceable_error(e, &fm))
    }
  }

  pub fn codegen(&self, ast: &mut CompiledDocument, compilation: &Compilation) -> Result<String> {
    let writer_config = BasicHtmlWriterConfig::default();
    let minify = self.config.minify.unwrap_or(matches!(
      compilation.options.mode,
      rspack_core::Mode::Production
    ));
    let codegen_config = CodegenConfig {
      minify,
      quotes: Some(true),
      tag_omission: Some(false),
      ..Default::default()
    };
    if let CompiledDocument::DocumentWithoutDoctype(ast) = ast {
      // The doctype was only injected to make the template parse as a document, it is not
      // part of the template, so it must not be emitted.
      ast
        .children
        .retain(|child| !matches!(child, Child::DocumentType(_)));
    }
    if minify {
      // Minify can't leak to user land because it doesn't implement `ToNapiValue` Trait
      GLOBALS.set(&Default::default(), || match ast {
        CompiledDocument::Document(ast) | CompiledDocument::DocumentWithoutDoctype(ast) => {
          minify_document_with_custom_css_minifier(
            ast,
            &MinifyOptions::<()>::default(),
            &LightningCssMinifier,
          )
        }
        CompiledDocument::DocumentFragment(ast) => {
          let context_element = create_html_content_element();
          minify_document_fragment_with_custom_css_minifier(
            ast,
            &context_element,
            &MinifyOptions::<()>::default(),
            &LightningCssMinifier,
          )
        }
      })
    }

    let mut output = String::new();
    let wr = BasicHtmlWriter::new(&mut output, None, writer_config);
    let mut r#gen = CodeGenerator::new(wr, codegen_config);
    ast.emit_to_codegen(&mut r#gen)?;
    Ok(output)
  }
}

/// Skips the leading whitespace and comments of `source`.
///
/// Whitespace and comments are allowed before the doctype (see the "initial" insertion
/// mode of the HTML parsing spec), e.g. `<!-- comment --><!DOCTYPE html>` is a valid
/// document.
fn skip_leading_whitespace_and_comments(source: &str) -> &str {
  let mut content = source.trim_start();

  while let Some(comment) = content.strip_prefix("<!--") {
    // `<!-->` and `<!--->` close an empty comment abruptly.
    let rest = comment
      .strip_prefix("->")
      .or_else(|| comment.strip_prefix('>'))
      .or_else(|| comment.find("-->").map(|end| &comment[end + "-->".len()..]));

    content = match rest {
      Some(rest) => rest.trim_start(),
      // An unterminated comment consumes the rest of the input.
      None => return "",
    };
  }

  content
}

fn create_html_content_element() -> Element {
  Element {
    span: DUMMY_SP,
    tag_name: "html".into(),
    namespace: Namespace::HTML,
    attributes: vec![],
    children: vec![],
    content: None,
    is_self_closing: false,
  }
}

pub fn html_parse_error_to_traceable_error(error: Error, fm: &SourceFile) -> rspack_error::Error {
  let message = error.message();
  let error = error.into_inner();
  let span = error.0;
  rspack_error::Error::from_string(
    Some(fm.src.clone().into_string()),
    span.real_lo() as usize,
    span.real_hi() as usize,
    "HTML parse error".to_string(),
    message.to_string(),
  )
}

struct LightningCssMinifier;

impl MinifyCss for LightningCssMinifier {
  type Options = ();

  fn minify_css(
    &self,
    _options: &MinifyCssOption<Self::Options>,
    data: String,
    mode: CssMinificationMode,
  ) -> Option<String> {
    let printer = PrinterOptions {
      minify: true,
      // Don't upgrade min-/max-width queries to range syntax in inline CSS.
      targets: Targets {
        include: Features::MediaRangeSyntax,
        ..Default::default()
      },
      ..Default::default()
    };
    // Returning None tells SWC to keep the original CSS.
    match mode {
      CssMinificationMode::Stylesheet => {
        let mut stylesheet = StyleSheet::parse(&data, Default::default()).ok()?;
        minify_stylesheet(&mut stylesheet, Default::default()).ok()?;
        let code = print_stylesheet(&stylesheet, printer).ok()?.code;
        // CSS serialization can turn an escaped string into an HTML end tag.
        if code.contains("</") && code.cow_to_ascii_lowercase().contains("</style") {
          return None;
        }
        Some(code)
      }
      CssMinificationMode::ListOfDeclarations => {
        let mut style = StyleAttribute::parse(&data, Default::default()).ok()?;
        style.minify(Default::default());
        Some(style.to_css(printer).ok()?.code)
      }
      CssMinificationMode::MediaQueryList => {
        let mut input = ParserInput::new(&data);
        let media = MediaList::parse(&mut Parser::new(&mut input), &Default::default()).ok()?;
        // Lightning CSS prints an empty list as "not all".
        if media.media_queries.is_empty() {
          return None;
        }
        media.to_css_string(printer).ok()
      }
    }
  }
}
