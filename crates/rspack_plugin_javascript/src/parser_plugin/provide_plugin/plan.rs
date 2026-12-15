use std::cell::OnceCell;

use smallvec::SmallVec;
use swc_next_ecma_ast::Span;

use super::parser::ProvideParserPlugin;
use crate::{BoxJavascriptParserPlugin, ConstPlugin, JavaScriptParserPluginDrive};

/// Only visit removed subtrees that might inject a module initializer. The
/// ordinary parser supplies lexical scopes and aliases, but dependency hooks
/// for imports, require, etc. must never see the removed code.
#[derive(Default)]
pub(crate) struct ProvideHooks {
  pub plugins: SmallVec<[ProvideParserPlugin; 2]>,
  drive: OnceCell<Box<JavaScriptParserPluginDrive>>,
  replacements: Vec<Span>,
  sites: Option<Vec<u32>>,
}

impl ProvideHooks {
  // Rebuild for each AST. A complex Define can move every following site.
  // Member roots can be aliased outside a removed subtree, so they still
  // require the normal scope-aware walk.
  pub(crate) fn begin_index(&mut self) -> bool {
    self.sites =
      (!self.plugins.is_empty() && self.plugins.iter().all(|p| p.names.is_empty())).then(Vec::new);
    self.sites.is_some()
  }

  pub(crate) fn reference(&mut self, name: &str, start: u32) {
    if let Some(sites) = &mut self.sites
      && self.plugins.iter().any(|p| p.provide.contains_key(name))
    {
      sites.push(start);
    }
  }

  pub(crate) fn finish_index(&mut self) {
    if let Some(sites) = &mut self.sites {
      sites.sort_unstable();
    }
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

  pub(super) fn is_replacement(&self, span: Span) -> bool {
    let index = self
      .replacements
      .partition_point(|edit| edit.end <= span.start);
    self
      .replacements
      .get(index)
      .is_some_and(|edit| edit.start < span.end)
  }

  pub fn drive_for(&self, source: &str, span: Span) -> Option<&JavaScriptParserPluginDrive> {
    // A negative result lets us skip the subtree. The reduced walk still
    // decides which sites actually initialize imports.
    if let Some(sites) = &self.sites {
      let i = sites.partition_point(|&start| start < span.start);
      if sites.get(i).is_none_or(|&start| start >= span.end) {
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
      Box::new(JavaScriptParserPluginDrive::new(plugins, None))
    }))
  }
}
