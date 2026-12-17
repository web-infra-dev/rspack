use std::sync::{Arc, OnceLock};

use rspack_core::{
  CachedConstDependency, ConcatenationNameAllocator, DependencyType, program_has_ident_with_prefix,
};
use rspack_error::Diagnostic;
use rspack_intern::Atom;
use rspack_plugin_javascript::{
  JavascriptParserPlugin,
  dependency::ESMCompatibilityDependency,
  visitors::{ExportedVariableInfo, HookMemberExpression, JavascriptParser, expr_name},
};
use rspack_util::swc::AstSubRangeExt;
use swc_next_ecma_ast::{Program, Span};

use crate::dependency::ExternalBindingBailout;

pub struct EsmLibParserPlugin;

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for EsmLibParserPlugin {
  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    // Direct CommonJS external bindings are introduced after parsing. A collision
    // cannot be repaired by the linker's top-level deconfliction, especially
    // inside wrapped modules or function parameters. Inspect decoded AST names
    // so escaped identifiers are covered as well.
    if parser.get_dependencies().iter().any(|dep| {
      matches!(
        dep.dependency_type(),
        DependencyType::CjsRequire
          | DependencyType::CjsFullRequire
          | DependencyType::CjsExportRequire
      )
    }) && program_has_ident_with_prefix(parser.ast.ast, "__rspack_")
    {
      parser.add_presentational_dependency(Arc::new(ExternalBindingBailout));
    }

    if parser.module_type.is_js_auto()
      && matches!(
        parser.build_meta.exports_type(),
        rspack_core::BuildMetaExportsType::Unset
      )
      && !parser.get_dependencies().iter().any(|dep| {
        matches!(
          dep.dependency_type(),
          DependencyType::CjsExportRequire
            | DependencyType::CjsExports
            | DependencyType::CjsFullRequire
            | DependencyType::CjsRequire
            | DependencyType::CjsSelfReference
            | DependencyType::CommonJSRequireContext
            | DependencyType::ModuleDecorator
        )
      })
    {
      // make module without any exports or module accessing not bail out
      parser
        .build_meta
        .set_exports_type(rspack_core::BuildMetaExportsType::Namespace);
      parser.add_presentational_dependency(Arc::new(ESMCompatibilityDependency::default()));
    }

    None
  }
}

#[derive(Default)]
pub(crate) struct IifeParserPlugin {
  // Each module gets its own import.meta object, even in a shared IIFE.
  binding: OnceLock<Atom>,
}

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for IifeParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    // UseStrictPlugin strips the leading directive. Restore it inside the
    // wrapper using the same entry directives as Rslib, if present.
    let ast = parser.ast.ast;
    if let Some(first) = ast.first(program.directives(ast))
      && ast.get_utf8(first.value(ast)) == "use strict"
    {
      parser
        .build_info
        .extras
        .entry("react_directives")
        .or_insert_with(|| serde_json::json!(["\"use strict\""]));
    }
    None
  }

  fn unhandled_expression_member_chain(
    &self,
    _parser: &mut JavascriptParser<'p>,
    root_info: &ExportedVariableInfo,
    _expr: HookMemberExpression,
  ) -> Option<bool> {
    // Walk the root so meta_property replaces it even with preserve-unknown.
    matches!(root_info, ExportedVariableInfo::Name(name) if name == expr_name::IMPORT_META)
      .then_some(false)
  }

  // Provide a fallback for import.meta uses left after DefinePlugin substitutions.
  fn meta_property(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_name: &str,
    span: Span,
  ) -> Option<bool> {
    if root_name != expr_name::IMPORT_META {
      return None;
    }
    let binding = self.binding.get_or_init(|| {
      parser.add_warning(Diagnostic::warn(
        "Empty import.meta".into(),
        "import.meta is unavailable in IIFE output and will be replaced with an empty object."
          .into(),
      ));
      // Avoid shadowing globals or being shadowed by nested bindings.
      const BASE: &str = "__rspack_import_meta__";
      let (ast, semantic) = (parser.ast.ast, parser.ast.semantic);
      let bindings = semantic
        .iter_symbols()
        .filter_map(|s| ast.get_wtf8(s.symbol.name).as_str());
      let globals = semantic
        .iter_references()
        .filter(|r| r.reference.symbol.is_none())
        .map(|r| ast.get_utf8(r.reference.name));
      let names = bindings
        .chain(globals)
        .filter(|name| name.starts_with(BASE));
      let mut allocator = ConcatenationNameAllocator::default();
      allocator.extend(names.map(Atom::from));
      allocator.find_new_name(BASE, &[])
    });
    // CachedConstDependency emits one declaration shared by all uses in this module.
    parser.add_presentational_dependency(Arc::new(CachedConstDependency::new(
      span.into(),
      binding.as_str().into(),
      "{}".into(),
    )));
    Some(true)
  }
}
