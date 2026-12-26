use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsInner, AsOption, AsPreset},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, AsModuleDependency, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyId, DependencyLocation, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ESMExportBinding, ESMExportInitFragment,
  EvaluatedInlinableValue, ExportNameOrSpec, ExportSpec, ExportsInfoArtifact, ExportsOfExportsSpec,
  ExportsSpec, LazyRole, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier,
  SideEffectsStateArtifact, TSEnumValue, TemplateContext, TemplateReplaceSource, UsedName,
};

use crate::{Atom, dependency::commonjs::OBJECT_PROTOTYPE_METHODS, is_export_inlined};

/// Names that are read from the enum object itself, so they can't be inlined: reverse
/// mappings (`Enum[0]`) and members inherited from `Object.prototype`.
fn enum_object_member_names(enum_value: &TSEnumValue) -> impl Iterator<Item = Atom> + '_ {
  enum_value.reverse_mapping_names().chain(
    OBJECT_PROTOTYPE_METHODS
      .iter()
      .map(|name| Atom::from(*name))
      .filter(|name| !enum_value.contains_key(name)),
  )
}

/// Most exports have neither an inline value nor TypeScript enum members.
#[cacheable]
#[derive(Debug)]
struct ExportSpecifierExtras {
  inlinable: Option<EvaluatedInlinableValue>,
  enum_value: Option<TSEnumValue>,
}

// Create __rspack_context.d(__rspack_exports, {}) for each export.
#[cacheable]
#[derive(Debug)]
pub struct ESMExportSpecifierDependency {
  id: DependencyId,
  range: DependencyRange,
  loc: Option<DependencyLocation>,
  #[cacheable(with=AsPreset)]
  name: Atom,
  #[cacheable(with=AsPreset)]
  value: Atom, // id
  #[cacheable(with=AsOption<AsInner>)]
  extras: Option<Box<ExportSpecifierExtras>>,
  this_free: bool,
}

impl ESMExportSpecifierDependency {
  pub fn new(
    name: Atom,
    value: Atom,
    inlinable: Option<EvaluatedInlinableValue>,
    enum_value: Option<TSEnumValue>,
    this_free: bool,
    range: DependencyRange,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      name,
      value,
      extras: (inlinable.is_some() || enum_value.is_some()).then(|| {
        Box::new(ExportSpecifierExtras {
          inlinable,
          enum_value,
        })
      }),
      this_free,
      range,
      loc,
      id: DependencyId::new(),
    }
  }

  fn enum_value(&self) -> Option<&TSEnumValue> {
    self.extras.as_ref()?.enum_value.as_ref()
  }

  pub(crate) fn clear_this_free(&mut self) {
    self.this_free = false;
  }
}

#[cacheable_dyn]
impl Dependency for ESMExportSpecifierDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn loc(&self) -> Option<DependencyLocation> {
    self.loc.clone()
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::EsmExportSpecifier
  }

  fn get_exports(
    &self,
    _mg: &ModuleGraph,
    _mg_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    let inlinable = self
      .extras
      .as_ref()
      .and_then(|extras| extras.inlinable.clone());
    let exports = match self.enum_value() {
      None => ExportsOfExportsSpec::Single {
        name: self.name.clone(),
        inlinable,
        this_free: self.this_free,
      },
      Some(enum_value) => {
        ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
          name: self.name.clone(),
          inlinable,
          exports: Some(
            enum_value
              .iter()
              .map(|(enum_name, enum_member)| (enum_name.clone(), enum_member.clone()))
              .chain(enum_object_member_names(enum_value).map(|name| (name, None)))
              .map(|(name, inlinable)| {
                ExportNameOrSpec::ExportSpec(ExportSpec {
                  name,
                  inlinable,
                  can_mangle: Some(false),
                  ..Default::default()
                })
              })
              .collect(),
          ),
          this_free: self.this_free.then_some(true),
          ..Default::default()
        })])
      }
    };
    Some(ExportsSpec {
      exports,
      priority: Some(1),
      can_mangle: None,
      terminal_binding: Some(true),
      from: None,
      dependencies: None,
      hide_export: None,
      exclude_exports: None,
    })
  }

  fn get_module_evaluation_side_effects_state(
    &self,
    _module_graph: &rspack_core::ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
    _connection_state_cache: &mut IdentifierMap<rspack_core::ConnectionState>,
  ) -> rspack_core::ConnectionState {
    rspack_core::ConnectionState::Active(false)
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::False
  }

  fn lazy_role(&self) -> Option<LazyRole> {
    Some(LazyRole::LocalExport(self.name.clone()))
  }
}

impl AsModuleDependency for ESMExportSpecifierDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMExportSpecifierDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMExportSpecifierDependencyTemplate::template_type())
  }
}

impl AsContextDependency for ESMExportSpecifierDependency {}

#[derive(Debug, Clone, Default)]
pub struct ESMExportSpecifierDependencyTemplate;

impl ESMExportSpecifierDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::EsmExportSpecifier)
  }
}

impl DependencyTemplate for ESMExportSpecifierDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    _source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMExportSpecifierDependency>()
      .expect(
        "ESMExportSpecifierDependencyTemplate should only be used for ESMExportSpecifierDependency",
      );
    let TemplateContext {
      init_fragments,
      compilation,
      module,
      runtime,
      concatenation_scope,
      ..
    } = code_generatable_context;
    if let Some(scope) = concatenation_scope {
      scope.register_export(
        dep.name.clone(),
        rspack_core::ConcatenatedExport::Binding(dep.value.clone()),
      );
      return;
    }
    // remove the enum decl export if all the enum members are inlined
    if let Some(enum_value) = dep.enum_value() {
      let all_enum_member_inlined = enum_value.iter().all(|(enum_key, enum_member)| {
        // if there are enum member need to keep origin/non-inlineable, then we need to keep the enum decl
        if enum_member.is_none() {
          return false;
        }
        let export_name = &[dep.name.clone(), enum_key.clone()];
        is_export_inlined(
          &compilation.exports_info_artifact,
          &module.identifier(),
          export_name,
          *runtime,
        )
      });
      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data(&module.identifier());
      let enum_object_used = enum_object_member_names(enum_value).any(|name| {
        exports_info
          .get_used_name(
            &compilation.exports_info_artifact,
            *runtime,
            &[dep.name.clone(), name],
          )
          .is_some()
      });
      if all_enum_member_inlined && !enum_object_used {
        return;
      }
    }

    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(&module.identifier());
    let Some(used_name) = exports_info.get_used_name(
      &compilation.exports_info_artifact,
      *runtime,
      std::slice::from_ref(&dep.name),
    ) else {
      return;
    };
    let used_name = match used_name {
      UsedName::Normal(vec) => {
        // only have one value for export specifier dependency
        vec[0].clone()
      }
      UsedName::Inlined(_) => return,
    };
    let is_circular_module = compilation
      .circular_modules
      .is_circular_module(&module.identifier());
    let is_mutated = module.build_info().mutated_bindings.contains(&dep.value);
    let is_deferred = compilation.get_module_graph().is_deferred(
      &compilation.imported_by_defer_modules_artifact,
      &module.identifier(),
    );
    let has_direct_eval = module.build_info().has_direct_eval;
    let binding = if matches!(is_circular_module, Some(false))
      && !is_mutated
      && !is_deferred
      && !has_direct_eval
    {
      ESMExportBinding::Value(dep.value.clone())
    } else {
      ESMExportBinding::Getter(dep.value.clone())
    };
    init_fragments.push(Box::new(ESMExportInitFragment::new(
      module.get_exports_argument(),
      vec![(used_name, binding)],
      is_circular_module,
    )));
  }
}
