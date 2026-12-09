use std::hash::Hash;

use itertools::Itertools;
use rspack_cacheable::{cacheable, cacheable_dyn, with::AsPreset};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsContextDependency, AsModuleDependency, Compilation, DEFAULT_EXPORT, Dependency,
  DependencyCodeGeneration, DependencyId, DependencyLocation, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ESMExportBinding, ESMExportInitFragment,
  ExportNameOrSpec, ExportSpec, ExportsInfoArtifact, ExportsOfExportsSpec, ExportsSpec, ForwardId,
  LazyUntil, ModuleGraph, ModuleGraphCacheArtifact, RuntimeCondition, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsageState, UsedName,
  filter_runtime, property_access, rspack_sources::ReplacementEnforce,
};
use rspack_hash::RspackHasher;

use crate::{Atom, ConstValue, parser_plugin::JS_DEFAULT_KEYWORD};

#[cacheable]
#[derive(Debug, Clone)]
pub enum DeclarationId {
  Id(String),
  Func(DeclarationInfo),
  Local(#[cacheable(with=AsPreset)] Atom),
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct DeclarationInfo {
  range: DependencyRange,
  prefix: String,
  suffix: String,
}

impl DeclarationInfo {
  pub fn new(range: DependencyRange, prefix: String, suffix: String) -> Self {
    Self {
      range,
      prefix,
      suffix,
    }
  }
}

#[cacheable]
#[derive(Debug)]
pub struct ESMExportExpressionDependency {
  id: DependencyId,
  range: DependencyRange,
  range_stmt: DependencyRange,
  prefix: String,
  declaration: Option<DeclarationId>,
  const_value: Option<ConstValue>,
  this_free: bool,
  loc: Option<DependencyLocation>,
}

impl ESMExportExpressionDependency {
  pub fn new(
    range: DependencyRange,
    range_stmt: DependencyRange,
    prefix: String,
    declaration: Option<DeclarationId>,
    const_value: Option<ConstValue>,
    this_free: bool,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      id: DependencyId::default(),
      range,
      range_stmt,
      declaration,
      const_value,
      this_free,
      prefix,
      loc,
    }
  }

  pub(crate) fn clear_this_free(&mut self) {
    self.this_free = false;
  }
}

#[cacheable_dyn]
impl Dependency for ESMExportExpressionDependency {
  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::EsmExportExpression
  }

  fn id(&self) -> &rspack_core::DependencyId {
    &self.id
  }

  fn loc(&self) -> Option<DependencyLocation> {
    self.loc.clone()
  }

  fn get_exports(
    &self,
    _mg: &ModuleGraph,
    _mg_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    Some(ExportsSpec {
      exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
        name: JS_DEFAULT_KEYWORD.clone(),
        inlinable: self
          .const_value
          .as_ref()
          .and_then(|const_value| const_value.as_inlinable().cloned()),
        this_free: self.this_free.then_some(true),
        ..Default::default()
      })]),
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
    _module_chain: &mut IdentifierSet,
    _connection_state_cache: &mut IdentifierMap<rspack_core::ConnectionState>,
  ) -> rspack_core::ConnectionState {
    rspack_core::ConnectionState::Active(false)
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::False
  }

  fn forward_id(&self) -> ForwardId {
    ForwardId::Id(JS_DEFAULT_KEYWORD.clone())
  }

  fn lazy_until(&self) -> Option<LazyUntil> {
    Some(LazyUntil::Local(JS_DEFAULT_KEYWORD.clone()))
  }
}

impl AsModuleDependency for ESMExportExpressionDependency {}
impl AsContextDependency for ESMExportExpressionDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMExportExpressionDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    if matches!(self.declaration, Some(DeclarationId::Local(_))) {
      let module_graph = compilation.get_module_graph();
      if let Some(module) = module_graph.get_parent_module(&self.id) {
        // A change elsewhere in the graph can expose the export earlier.
        compilation
          .circular_modules
          .is_circular_module(module)
          .hash(hasher);
        module_graph
          .is_deferred(&compilation.imported_by_defer_modules_artifact, module)
          .hash(hasher);
      }
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMExportExpressionDependencyTemplate::template_type())
  }
}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ESMExportExpressionDependencyTemplate;

impl ESMExportExpressionDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::EsmExportExpression)
  }
}

impl DependencyTemplate for ESMExportExpressionDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMExportExpressionDependency>()
      .expect(
        "ESMExportExpressionDependencyTemplate should only be used for ESMExportExpressionDependency",
      );
    let TemplateContext {
      compilation,
      runtime,
      module,
      init_fragments,
      concatenation_scope,
      runtime_template,
      ..
    } = code_generatable_context;

    let module_identifier = module.identifier();
    let is_circular_module = compilation
      .circular_modules
      .is_circular_module(&module_identifier);

    if let Some(DeclarationId::Local(local)) = &dep.declaration
      && let Some(scope) = concatenation_scope
      // A cyclic import can read the default binding before this statement runs.
      && matches!(is_circular_module, Some(false))
      && !module.build_info().has_direct_eval
      && !module.build_info().mutated_bindings.contains(local)
      && !compilation.get_module_graph().is_deferred(
        &compilation.imported_by_defer_modules_artifact,
        &module_identifier,
      )
    {
      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data(&module_identifier);
      let default_export = exports_info.get_read_only_export_info(&JS_DEFAULT_KEYWORD);
      // InnerGraph can wrap an unused or runtime-conditional expression.
      let used = filter_runtime(*runtime, |runtime| {
        default_export.get_used(runtime) != UsageState::Unused
      });
      if matches!(used, RuntimeCondition::Boolean(true)) {
        scope.register_export(JS_DEFAULT_KEYWORD.clone(), local.to_string());
        // Keep a statement boundary when the adjacent statements use ASI.
        source.replace_static(dep.range_stmt.start, dep.range_stmt.end, ";", None);
        return;
      }
    }

    let declaration_name = match &dep.declaration {
      Some(DeclarationId::Id(id)) => Some(id.as_str()),
      Some(DeclarationId::Func(func)) => {
        source.replace(
          func.range.start,
          func.range.end,
          format!("{}{}{}", func.prefix, DEFAULT_EXPORT, func.suffix),
          None,
        );
        Some(DEFAULT_EXPORT)
      }
      Some(DeclarationId::Local(_)) | None => None,
    };
    if let Some(name) = declaration_name {
      if let Some(scope) = concatenation_scope {
        scope.register_export(JS_DEFAULT_KEYWORD.clone(), name.to_string());
      } else if let Some(used) = compilation
        .exports_info_artifact
        .get_exports_info_data(&module_identifier)
        .get_used_name(
          &compilation.exports_info_artifact,
          *runtime,
          std::slice::from_ref(&JS_DEFAULT_KEYWORD),
        )
        && let UsedName::Normal(used) = used
      {
        let local = Atom::from(name);
        let is_mutated = module.build_info().mutated_bindings.contains(&local);
        let is_deferred = compilation.get_module_graph().is_deferred(
          &compilation.imported_by_defer_modules_artifact,
          &module_identifier,
        );
        let has_direct_eval = module.build_info().has_direct_eval;
        let binding = if matches!(is_circular_module, Some(false))
          && !is_mutated
          && !is_deferred
          && !has_direct_eval
        {
          ESMExportBinding::Value(Atom::from(format!("/* export default binding */ {name}")))
        } else {
          ESMExportBinding::Getter(Atom::from(format!("/* export default binding */ {name}")))
        };
        init_fragments.push(Box::new(ESMExportInitFragment::new(
          module.get_exports_argument(),
          vec![(
            used
              .iter()
              .map(|i| i.to_string())
              .collect_vec()
              .join("")
              .into(),
            binding,
          )],
          is_circular_module,
        )));
      } else {
        // do nothing for unused or inlined
      }

      source.replace(
        dep.range_stmt.start,
        dep.range.start,
        format!("/* export default */ {}", dep.prefix),
        None,
      );
    } else {
      // 'var' is a little bit incorrect as TDZ is not correct, but we can't use 'const'
      let supports_const = compilation.options.output.environment.supports_const();
      let content = if let Some(scope) = concatenation_scope {
        scope.register_export(JS_DEFAULT_KEYWORD.clone(), DEFAULT_EXPORT.to_string());
        format!(
          "/* export default */ {} {DEFAULT_EXPORT} = ",
          if supports_const { "const" } else { "var" }
        )
      } else if let Some(used) = compilation
        .exports_info_artifact
        .get_exports_info_data(&module_identifier)
        .get_used_name(
          &compilation.exports_info_artifact,
          *runtime,
          std::slice::from_ref(&JS_DEFAULT_KEYWORD),
        )
      {
        if let UsedName::Normal(used) = used {
          if supports_const {
            let is_deferred = compilation.get_module_graph().is_deferred(
              &compilation.imported_by_defer_modules_artifact,
              &module_identifier,
            );
            let has_direct_eval = module.build_info().has_direct_eval;
            let binding =
              if matches!(is_circular_module, Some(false)) && !is_deferred && !has_direct_eval {
                ESMExportBinding::Value(DEFAULT_EXPORT.into())
              } else {
                ESMExportBinding::Getter(DEFAULT_EXPORT.into())
              };
            init_fragments.push(Box::new(ESMExportInitFragment::new(
              module.get_exports_argument(),
              vec![(
                used
                  .iter()
                  .map(|i| i.to_string())
                  .collect_vec()
                  .join("")
                  .into(),
                binding,
              )],
              is_circular_module,
            )));
            format!("/* export default */ const {DEFAULT_EXPORT} = ")
          } else {
            format!(
              r#"/* export default */ {}{} = "#,
              runtime_template.render_exports_argument(module.get_exports_argument()),
              property_access(used, 0)
            )
          }
        } else {
          format!("/* inlined export default */ var {DEFAULT_EXPORT} = ")
        }
      } else {
        format!("/* unused export default */ var {DEFAULT_EXPORT} = ")
      };

      source.replace(
        dep.range_stmt.start,
        dep.range.start,
        format!("{}({}", content, dep.prefix),
        None,
      );
      source.replace_static_with_enforce(
        dep.range.end,
        dep.range_stmt.end,
        ");",
        None,
        ReplacementEnforce::Post,
      );
    }
  }
}
