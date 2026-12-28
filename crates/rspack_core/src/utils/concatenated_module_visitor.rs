use std::ops::Range;

use compact_str::CompactString;
use rspack_intern::Atom;
use rspack_sources::ReplaceSource;
use rspack_util::{SpanExt, concat_string};
use swc_next_ecma_ast::{Span, SymbolId};

/// An owned declaration or reference position retained after dropping the AST.
#[derive(Debug)]
pub struct ConcatenatedModuleIdent {
  pub name: Atom,
  pub span: Span,
  pub shorthand: bool,
}

/// A declaration or reference of a resolved symbol; its name is held by the group.
#[derive(Debug)]
pub struct ConcatenatedModuleReference {
  pub span: Span,
  pub shorthand: bool,
}

/// A group of declarations and references that must be renamed together.
#[derive(Debug)]
pub struct ConcatenatedModuleSymbol {
  pub id: SymbolId,
  pub name: Atom,
  /// Occurrences in the analysis's shared reference buffer.
  pub references: Range<usize>,
}

/// Owned renaming facts extracted from semantic for module rendering and caches.
/// Each group includes all occurrences of its linked symbols, even unused declarations.
#[derive(Debug, Default)]
pub struct ConcatenatedModuleAnalysis {
  /// Top-level rename groups in source order.
  pub symbols: Vec<ConcatenatedModuleSymbol>,
  /// Deduplicated names of non-top-level bindings, used only to avoid name collisions.
  pub non_top_level_names: Vec<Atom>,
  pub references: Vec<ConcatenatedModuleReference>,
  pub global_scope_ident: Vec<ConcatenatedModuleIdent>,
}

impl ConcatenatedModuleAnalysis {
  pub fn used_names(&self) -> impl Iterator<Item = &Atom> {
    self
      .symbols
      .iter()
      .map(|symbol| &symbol.name)
      .chain(self.names_to_avoid())
  }

  pub(crate) fn names_to_avoid(&self) -> impl Iterator<Item = &Atom> {
    self.non_top_level_names().iter().chain(
      self
        .unresolved_references()
        .map(|reference| &reference.name),
    )
  }

  pub fn non_top_level_names(&self) -> &[Atom] {
    &self.non_top_level_names
  }

  pub fn symbol_groups(&self) -> impl Iterator<Item = &ConcatenatedModuleSymbol> {
    self.symbols.iter()
  }

  pub fn unresolved_references(&self) -> impl Iterator<Item = &ConcatenatedModuleIdent> {
    self.global_scope_ident.iter()
  }

  pub fn rename_symbol(
    &self,
    symbol: &ConcatenatedModuleSymbol,
    name: &str,
    source: &mut ReplaceSource,
  ) {
    for ident in &self.references[symbol.references.clone()] {
      if ident.shorthand {
        source.insert(ident.span.real_hi(), concat_string!(": ", name), None);
      } else {
        source.replace_compact(
          ident.span.real_lo(),
          ident.span.real_hi(),
          CompactString::new(name),
        );
      }
    }
  }
}
