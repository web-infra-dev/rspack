use std::{cell::OnceCell, sync::Arc};

use cow_utils::CowUtils;
use itertools::Itertools;
use rspack_core::{BoxDependency, DependencyRange};
use rspack_intern::Atom;
use rspack_util::swc::AstSubRangeExt;
use rustc_hash::FxHashSet as HashSet;
use smallvec::SmallVec;
use swc_next_ecma_ast::{CallExpression, GetSpan, Span};

use super::{super::JavascriptParserPlugin, ProvideValue, VALUE_DEP_PREFIX};
use crate::{
  BoxJavascriptParserPlugin, ConstPlugin, JavaScriptParserPluginDrive,
  dependency::ProvideDependency,
  visitors::{HookMemberExpression, JavascriptParser, WalkMode},
};

const SOURCE_DOT: &str = r#"."#;
const MODULE_DOT: &str = r#"_dot_"#;

/// Only visit removed subtrees that might inject a module initializer. The
/// ordinary parser supplies lexical scopes and aliases, but dependency hooks
/// for imports, require, etc. must never see the removed code.
#[derive(Default)]
pub(crate) struct ProvideHooks {
  pub plugins: SmallVec<[ProvideParserPlugin; 2]>,
  drive: OnceCell<Box<JavaScriptParserPluginDrive>>,
  replacements: Vec<Span>,
  sites: Option<Vec<swc_next_ecma_transformer_plugins::Injection<()>>>,
}

impl ProvideHooks {
  // Only a negative result lets us skip a removed subtree. The reduced
  // dependency walk still decides which sites actually initialize imports.
  pub(crate) fn index(
    &mut self,
    ast: &swc_next_ecma_ast::Ast<'_>,
    semantic: &swc_next_ecma_semantic::Semantic<'_>,
  ) {
    if self.plugins.is_empty() || self.plugins.iter().any(|p| !p.names.is_empty()) {
      return;
    }
    self.sites = Some(swc_next_ecma_transformer_plugins::ProvidePlugin::plan(
      ast,
      semantic,
      |name| {
        self
          .plugins
          .iter()
          .any(|p| p.provide.contains_key(name))
          .then_some(())
      },
    ));
  }

  // Provide matches original references, not new names in Define's text.
  // ReplaceSource returns sorted edits in the original byte coordinates.
  pub fn record_replacements(&mut self, source: &rspack_core::rspack_sources::ReplaceSource) {
    let mut original = 0;
    let mut generated = 0;
    for edit in source.replacements() {
      let start = generated + edit.start().saturating_sub(original);
      generated = start + edit.content().len() as u32;
      original = original.max(edit.end());
      self.replacements.push(Span::new(start, generated));
    }
  }

  fn is_replacement(&self, span: Span) -> bool {
    let index = self
      .replacements
      .partition_point(|edit| edit.end <= span.start);
    self
      .replacements
      .get(index)
      .is_some_and(|edit| edit.start < span.end)
  }

  pub fn drive_for(&self, source: &str, span: Span) -> Option<&JavaScriptParserPluginDrive> {
    // Member roots can be aliased outside this span. Escaped identifiers
    // also need the full name lookup. A substring hit alone never injects.
    if let Some(sites) = &self.sites {
      let i = sites.partition_point(|site| site.span.start < span.start);
      if sites.get(i).is_none_or(|site| site.span.start >= span.end) {
        return None;
      }
    } else if !self
      .plugins
      .iter()
      .any(|plugin| plugin.may_match(&source[span.start as usize..span.end as usize]))
    {
      return None;
    }
    Some(self.drive.get_or_init(|| {
      let mut plugins: Vec<BoxJavascriptParserPlugin> = Vec::new();
      for plugin in &self.plugins {
        let mut plugin = plugin.clone();
        plugin.initialization_only = true;
        plugins.push(Box::new(plugin));
      }
      plugins.push(Box::new(ConstPlugin));
      Box::new(JavaScriptParserPluginDrive::new(plugins))
    }))
  }
}

#[derive(Clone)]
pub(crate) struct ProvideParserPlugin {
  provide: Arc<ProvideValue>,
  names: Arc<HashSet<String>>,
  initialization_only: bool,
}

impl ProvideParserPlugin {
  pub fn new(provide: Arc<ProvideValue>, names: Arc<HashSet<String>>) -> Self {
    Self {
      provide,
      names,
      initialization_only: false,
    }
  }

  pub(crate) fn conflicts(&self, table: &crate::define_plugin::DefineTable) -> bool {
    table.literals.as_ref().is_some_and(|rules| {
      self
        .provide
        .keys()
        .any(|name| rules.contains_root(name.split('.').next().unwrap_or_default()))
    })
  }

  pub(crate) fn may_match(&self, source: &str) -> bool {
    !self.names.is_empty()
      || self.provide.len() > 8
      || memchr::memmem::find(source.as_bytes(), br"\u").is_some()
      || self
        .provide
        .keys()
        .any(|key| memchr::memmem::find(source.as_bytes(), key.as_bytes()).is_some())
  }

  fn add_provide_dep(&self, name: &str, span: Span, parser: &mut JavascriptParser) -> bool {
    if let Some(requests) = self.provide.get(name) {
      // Respect plugin order during Define rewriting, but wait for the
      // dependency walk to decide whether this reference survives.
      if matches!(parser.walk_mode, WalkMode::RewriteDefines(_)) {
        return true;
      }
      if parser
        .provide
        .is_some_and(|hooks| hooks.is_replacement(span))
      {
        return false;
      }
      let name_identifier = if name.contains(SOURCE_DOT) {
        format!(
          "__rspack_provide_{}",
          name.cow_replace(SOURCE_DOT, MODULE_DOT)
        )
      } else {
        name.to_string()
      };
      let range = DependencyRange::from(span);
      let loc = parser.to_dependency_location(range);
      let dep = ProvideDependency::new(
        range,
        Atom::from(requests[0].as_str()),
        name_identifier,
        requests[1..]
          .iter()
          .map(|s| Atom::from(s.as_str()))
          .collect_vec(),
        loc,
      );
      let dep = if self.initialization_only {
        dep.initialization_only()
      } else {
        dep
      };
      parser.add_dependency(BoxDependency::new(dep));

      // add value dependency
      let cache_key = format!("{VALUE_DEP_PREFIX}{name}");
      parser
        .build_info
        .value_dependencies
        .insert(cache_key, requests.join("."));
      return true;
    }
    false
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ProvideParserPlugin {
  fn can_rename(&self, _parser: &mut JavascriptParser<'p>, str: &str) -> Option<bool> {
    self.names.contains(str).then_some(true)
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if self.add_provide_dep(for_name, expr.callee(ast).span(ast), parser) {
      // FIXME: webpack use `walk_expression` here
      parser.walk_arguments(ast.nodes(expr.arguments(ast)));
      return Some(true);
    }
    None
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    self
      .add_provide_dep(for_name, expr.span(parser.ast.ast), parser)
      .then_some(true)
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    self.add_provide_dep(for_name, span, parser).then_some(true)
  }
}
