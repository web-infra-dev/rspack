use rspack_collections::IdentifierSet;
use rspack_core::{
  Compilation, ConcatenatedModule, CssExportType, DependenciesBlock, Dependency, DependencyId,
  DependencyType, Module, ModuleIdentifier, sort_by_source_order,
};
use rspack_error::Result;
use rustc_hash::FxHashSet;

use crate::{
  css_exports::{find_css_export_target, resolve_imported_local_ident},
  dependency::{
    CssExportKind, CssIcssExportDependency, CssIcssImportDependency, CssImportDependency,
  },
};

pub(super) fn unwrap_concatenated_module<'g>(
  compilation: &'g Compilation,
  module: &'g dyn Module,
) -> Option<&'g dyn Module> {
  if let Some(concatenated) = module.downcast_ref::<ConcatenatedModule>() {
    compilation
      .get_module_graph()
      .module_by_identifier(&concatenated.get_root())
      .map(AsRef::as_ref)
  } else {
    Some(module)
  }
}

fn canonical_module_identifier(module: &dyn Module) -> ModuleIdentifier {
  module
    .downcast_ref::<ConcatenatedModule>()
    .map_or_else(|| module.identifier(), ConcatenatedModule::get_root)
}

#[derive(Default, Clone, Copy)]
pub(super) struct CssExportRequirements {
  pub css: bool,
  pub js: bool,
}

pub(super) struct CssModuleGraphWalker<'g> {
  compilation: &'g Compilation,
  active_exports: FxHashSet<DependencyId>,
  active_imports: IdentifierSet,
}

impl<'g> CssModuleGraphWalker<'g> {
  pub(super) fn new(compilation: &'g Compilation) -> Self {
    Self {
      compilation,
      active_exports: Default::default(),
      active_imports: Default::default(),
    }
  }

  pub(super) fn visit_css_export_dependency<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    id: DependencyId,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<S::ExportValue> {
    self.visit_css_export_dependency_inner(sink, id, requirements, follow_self_imports, None)
  }

  fn visit_css_export_dependency_inner<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    id: DependencyId,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
    suppress_import: Option<DependencyId>,
  ) -> Result<S::ExportValue> {
    if self.active_exports.contains(&id) || !sink.should_visit_export(id) {
      return Ok(S::ExportValue::default());
    }
    self.active_exports.insert(id);
    let dependency = self.compilation.get_module_graph().dependency_by_id(&id);
    let result = if let Some(import) = dependency.downcast_ref::<CssIcssImportDependency>() {
      self.visit_icss_import(sink, import, requirements, follow_self_imports)
    } else if let Some(export) = dependency.downcast_ref::<CssIcssExportDependency>() {
      visit_definition(
        self,
        sink,
        export,
        requirements,
        follow_self_imports,
        suppress_import,
      )
    } else {
      Ok(S::ExportValue::default())
    };
    self.active_exports.remove(&id);
    result
  }

  fn visit_icss_import<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    import: &'g CssIcssImportDependency,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<S::ExportValue> {
    let Some(module) = find_css_export_target(self.compilation, import.id()) else {
      return Ok(S::ExportValue::default());
    };
    if sink.visit_module(module) {
      self.walk_css_imports(sink, module, true)?;
    }
    sink.visit_icss_import(self, import, module, requirements, follow_self_imports)
  }

  fn find_css_import(
    &self,
    id: &DependencyId,
  ) -> Option<(&'g CssImportDependency, &'g dyn Module)> {
    let graph = self.compilation.get_module_graph();
    let dependency = graph
      .dependency_by_id(id)
      .downcast_ref::<CssImportDependency>()?;
    let module = graph.get_module_by_dependency_id(id)?;
    Some((dependency, module.as_ref()))
  }

  fn css_import_parent(&self, dependency: &CssImportDependency) -> Option<&'g dyn Module> {
    let graph = self.compilation.get_module_graph();
    let id = graph.get_parent_module(dependency.id())?;
    graph.module_by_identifier(id).map(AsRef::as_ref)
  }

  pub(super) fn is_css_import_inlined_style(
    &self,
    dependency: &CssImportDependency,
    module: &dyn Module,
  ) -> bool {
    let parent_has_conditions = self.css_import_parent(dependency).is_some_and(|parent| {
      parent
        .build_info()
        .css
        .as_deref()
        .is_some_and(|css| css.has_render_conditions())
    });
    parent_has_conditions
      || dependency.render_conditions().next().is_some()
      || crate::utils::css_module_export_type(module) != Some(CssExportType::Style)
  }

  pub(super) fn is_active_import(&self, identifier: &ModuleIdentifier) -> bool {
    self.active_imports.contains(identifier)
  }

  pub(super) fn unwrap_concatenated_module(
    &self,
    module: &'g dyn Module,
  ) -> Option<&'g dyn Module> {
    unwrap_concatenated_module(self.compilation, module)
  }
  /// Visit source imports in source order (respecting topological `composes`
  /// order when present). The sink controls global dedup and whether an import
  /// is embedded; recursively embedded CSS includes its own source imports
  /// before the sink consumes its output.
  pub(super) fn walk_css_imports<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    module: &dyn Module,
    include_import_sources: bool,
  ) -> Result<()> {
    let root = canonical_module_identifier(module);
    if !self.active_imports.insert(root) {
      return Ok(());
    }
    let result = self.walk_css_import_dependencies(sink, module, include_import_sources);
    self.active_imports.remove(&root);
    result
  }

  fn walk_css_import_dependencies<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    module: &dyn Module,
    include_import_sources: bool,
  ) -> Result<()> {
    let Some(module) = unwrap_concatenated_module(self.compilation, module) else {
      return Ok(());
    };
    let dependencies = sort_by_source_order(
      module
        .get_dependencies()
        .iter()
        .filter(|dependency| {
          matches!(
            dependency.dependency_type(),
            DependencyType::CssImport | DependencyType::CssIcssImport | DependencyType::CssUrl
          )
        })
        .map(|dependency| (dependency.source_order(), dependency.as_ref())),
    );
    for dependency in dependencies {
      match dependency.dependency_type() {
        DependencyType::CssIcssImport => {
          self.visit_css_export_dependency(
            sink,
            *dependency.id(),
            CssExportRequirements::default(),
            true,
          )?;
        }
        DependencyType::CssUrl => {
          if let Some(module) = self
            .compilation
            .get_module_graph()
            .get_module_by_dependency_id(dependency.id())
          {
            sink.visit_module(module.as_ref());
          }
        }
        DependencyType::CssImport => {
          let Some((dependency, module)) = self.find_css_import(dependency.id()) else {
            continue;
          };
          let identifier = canonical_module_identifier(module);
          if !self.active_imports.insert(identifier) {
            continue;
          }
          let result = if let Some(state) =
            sink.enter_import(self, dependency, module, include_import_sources)?
          {
            self.walk_css_import_dependencies(sink, module, true)?;
            sink.leave_import(dependency, module, state)
          } else {
            Ok(())
          };
          self.active_imports.remove(&identifier);
          result?;
        }
        _ => {}
      }
    }
    Ok(())
  }
}

pub(super) trait CssModuleGraphSink<'g>: Send {
  type ExportValue: Default + Send;
  type State: Send;

  /// Visit a dependency target. Return whether to follow an ICSS target's imports.
  fn visit_module(&mut self, _module: &dyn Module) -> bool {
    false
  }

  fn should_visit_export(&mut self, _id: DependencyId) -> bool {
    true
  }
  fn reference(&mut self, _from: DependencyId, _to: DependencyId) {}
  fn compose(&mut self, _from: DependencyId, _to: DependencyId) {}
  fn local(
    &mut self,
    _export: &'g CssIcssExportDependency,
    _requirements: CssExportRequirements,
  ) -> Self::ExportValue {
    Self::ExportValue::default()
  }
  fn append_literal(
    &self,
    _value: &mut Self::ExportValue,
    _text: &'g str,
    _requirements: CssExportRequirements,
  ) {
  }
  fn append_reference(&self, _value: &mut Self::ExportValue, _reference: Self::ExportValue) {}
  fn append_compose(&self, _value: &mut Self::ExportValue, _compose: Self::ExportValue) {}
  fn visit_icss_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _import: &'g CssIcssImportDependency,
    _module: &'g dyn Module,
    _requirements: CssExportRequirements,
    _follow_self_imports: bool,
  ) -> Result<Self::ExportValue> {
    Ok(Self::ExportValue::default())
  }

  fn enter_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _dependency: &'g CssImportDependency,
    _module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<Option<Self::State>> {
    Ok(None)
  }
  fn leave_import(
    &mut self,
    _dependency: &'g CssImportDependency,
    _module: &'g dyn Module,
    _state: Self::State,
  ) -> Result<()> {
    Ok(())
  }
}

fn visit_definition<'g, S: CssModuleGraphSink<'g>>(
  walker: &mut CssModuleGraphWalker<'g>,
  sink: &mut S,
  export: &'g CssIcssExportDependency,
  requirements: CssExportRequirements,
  follow_self_imports: bool,
  suppress_import: Option<DependencyId>,
) -> Result<S::ExportValue> {
  let mut resolved = match export.kind {
    CssExportKind::LocalIdent | CssExportKind::LocalDashedIdent => sink.local(export, requirements),
    CssExportKind::ImportedSelector { import } => {
      if resolve_imported_local_ident(walker.compilation, import).is_some() {
        if suppress_import == Some(import) {
          S::ExportValue::default()
        } else {
          walker.visit_css_export_dependency(sink, import, requirements, follow_self_imports)?
        }
      } else {
        sink.local(export, requirements)
      }
    }
    CssExportKind::ImportedSelectorCompose { import } => {
      let mut resolved = S::ExportValue::default();
      if resolve_imported_local_ident(walker.compilation, import).is_some() {
        for id in &export.composes {
          sink.compose(*export.id(), *id);
          let value =
            walker.visit_css_export_dependency(sink, *id, requirements, follow_self_imports)?;
          sink.append_compose(&mut resolved, value);
        }
      } else {
        for reference in &export.references {
          sink.reference(*export.id(), reference.dependency_id);
          let value = walker.visit_css_export_dependency(
            sink,
            reference.dependency_id,
            requirements,
            follow_self_imports,
          )?;
          sink.append_reference(&mut resolved, value);
        }
      }
      return Ok(resolved);
    }
    CssExportKind::Value | CssExportKind::ImportedSelectorExport { .. } => {
      let mut resolved = S::ExportValue::default();
      let mut cursor = 0;
      for reference in &export.references {
        sink.reference(*export.id(), reference.dependency_id);
        let text = &export.value[cursor..reference.range.start as usize];
        if (requirements.css || requirements.js) && !text.is_empty() {
          sink.append_literal(&mut resolved, text, requirements);
        }
        let value = walker.visit_css_export_dependency(
          sink,
          reference.dependency_id,
          requirements,
          follow_self_imports,
        )?;
        sink.append_reference(&mut resolved, value);
        cursor = reference.range.end as usize;
      }
      let tail = &export.value[cursor..];
      if (requirements.css || requirements.js) && (!tail.is_empty() || export.references.is_empty())
      {
        sink.append_literal(&mut resolved, tail, requirements);
      }
      resolved
    }
  };
  let compose_suppress = match export.kind {
    CssExportKind::ImportedSelectorExport { import } => Some(import),
    _ => None,
  };
  for id in &export.composes {
    sink.compose(*export.id(), *id);
    let value = walker.visit_css_export_dependency_inner(
      sink,
      *id,
      requirements,
      follow_self_imports,
      compose_suppress,
    )?;
    sink.append_compose(&mut resolved, value);
  }
  Ok(resolved)
}
