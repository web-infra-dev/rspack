use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsModuleDependency, Compilation, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyId, DependencyRange, DependencyType, RuntimeSpec,
};
use rspack_hash::{RspackHash, RspackHasher, rspack_hash_object};

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq, RspackHash)]
pub enum CssIcssSymbolKind {
  /// A selector or declaration is rewritten without marking its export used.
  LocalDeclaration,
  /// A local reference also keeps its definition alive, such as `animation: spin`.
  LocalReference,
  /// An ICSS value is substituted into the source; local identifiers resolved
  /// through it are CSS-escaped while literal `@value` text is emitted verbatim.
  IcssReference,
  /// An ICSS value substituted into a global class selector identifier position.
  /// Imported `LocalIdent` targets are rendered via `render_local_ident` (escaped
  /// and without composed classes); plain `@value` tokens fall back to raw text.
  IcssSelectorReference,
  /// An imported dashed identifier (e.g. `var(--foo from "./vars.module.css")`).
  /// Resolved `LocalDashedIdent` targets are rendered via `render_local_ident`;
  /// unresolved targets (such as non-module CSS) keep the original dashed name.
  IcssDashedReference,
  /// An implicit grid line uses the generated area name with its original suffix.
  LocalGridStart,
  LocalGridEnd,
}

/// One source occurrence of a CSS symbol, pointing to its shared definition.
/// In `@value color: red; .button { color: color }`, this stores the range of
/// the last `color` and the ID of its definition. `animation: spin` similarly
/// references the local keyframe definition and escapes its generated identifier.
/// Binding the ID during parse preserves uses before a later redefinition.
#[cacheable]
#[derive(Debug)]
pub struct CssIcssSymbolDependency {
  id: DependencyId,
  pub target: DependencyId,
  range: DependencyRange,
  pub kind: CssIcssSymbolKind,
}
impl CssIcssSymbolDependency {
  pub fn new(target: DependencyId, range: DependencyRange, kind: CssIcssSymbolKind) -> Self {
    Self {
      id: DependencyId::new(),
      target,
      range,
      kind,
    }
  }
}
#[cacheable_dyn]
impl Dependency for CssIcssSymbolDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }
  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::CssExport
  }
  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::CssIcssSymbol
  }
  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }
  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}
#[cacheable_dyn]
impl DependencyCodeGeneration for CssIcssSymbolDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    _compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    rspack_hash_object!(hasher, {
      "range" => &self.range,
      "kind" => &self.kind,
    });
  }
}
impl AsContextDependency for CssIcssSymbolDependency {}
impl AsModuleDependency for CssIcssSymbolDependency {}
