use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, AsModuleDependency, DEFAULT_EXPORT, Dependency, DependencyCodeGeneration,
  DependencyId, DependencyLocation, DependencyRange, DependencyTemplate, DependencyTemplateType,
  DependencyType, ESMExportBinding, ESMExportInitFragment, EvaluatedInlinableValue,
  ExportNameOrSpec, ExportSpec, ExportsInfoArtifact, ExportsOfExportsSpec, ExportsSpec, ForwardId,
  LazyRole, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, SideEffectsStateArtifact,
  TemplateContext, TemplateReplaceSource, UsedName, property_access,
  rspack_sources::ReplacementEnforce,
};
use rspack_util::concat_string;

use super::is_constant_local_binding;
use crate::{Atom, parser_plugin::JS_DEFAULT_KEYWORD};

#[cacheable]
#[derive(Debug, Clone)]
pub enum DeclarationId {
  Id(String),
  Func(DeclarationInfo),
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
  inlinable: Option<EvaluatedInlinableValue>,
  this_free: bool,
  loc: Option<DependencyLocation>,
}

impl ESMExportExpressionDependency {
  pub fn new(
    range: DependencyRange,
    range_stmt: DependencyRange,
    prefix: String,
    declaration: Option<DeclarationId>,
    inlinable: Option<EvaluatedInlinableValue>,
    this_free: bool,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      id: DependencyId::default(),
      range,
      range_stmt,
      declaration,
      inlinable,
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
    mg: &ModuleGraph,
    _mg_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    let local = match &self.declaration {
      Some(DeclarationId::Id(name)) => Atom::from(name.as_str()),
      Some(DeclarationId::Func(_)) | None => DEFAULT_EXPORT.into(),
    };
    Some(ExportsSpec {
      exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
        name: JS_DEFAULT_KEYWORD.clone(),
        inlinable: self.inlinable.clone(),
        this_free: self.this_free.then_some(true),
        constant: Some(is_constant_local_binding(mg, &self.id, &local)),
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
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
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

  fn lazy_role(&self) -> Option<LazyRole> {
    Some(LazyRole::LocalExport(JS_DEFAULT_KEYWORD.clone()))
  }
}

impl AsModuleDependency for ESMExportExpressionDependency {}
impl AsContextDependency for ESMExportExpressionDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMExportExpressionDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMExportExpressionDependencyTemplate::template_type())
  }
}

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

    if let Some(declaration) = &dep.declaration {
      let name = match declaration {
        DeclarationId::Id(id) => id,
        DeclarationId::Func(func) => {
          source.replace(
            func.range.start,
            func.range.end,
            format!("{}{}{}", func.prefix, DEFAULT_EXPORT, func.suffix),
            None,
          );
          DEFAULT_EXPORT
        }
      };

      if let Some(scope) = concatenation_scope {
        scope.register_export(
          JS_DEFAULT_KEYWORD.clone(),
          rspack_core::ConcatenatedExport::Binding(name.into()),
        );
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
          vec![(used[0].clone(), binding)],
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
      let declaration = |prefix: &str| concat_string!(prefix, DEFAULT_EXPORT, " = (", dep.prefix);
      let content = if let Some(scope) = concatenation_scope {
        scope.register_export(
          JS_DEFAULT_KEYWORD.clone(),
          rspack_core::ConcatenatedExport::Value(DEFAULT_EXPORT.into()),
        );
        declaration(if supports_const {
          "/* export default */ const "
        } else {
          "/* export default */ var "
        })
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
              vec![(used[0].clone(), binding)],
              is_circular_module,
            )));
            declaration("/* export default */ const ")
          } else {
            concat_string!(
              "/* export default */ ",
              runtime_template.render_exports_argument(module.get_exports_argument()),
              property_access(used, 0),
              " = (",
              dep.prefix
            )
          }
        } else {
          declaration("/* inlined export default */ var ")
        }
      } else {
        declaration("/* unused export default */ var ")
      };

      source.replace(dep.range_stmt.start, dep.range.start, content, None);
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
