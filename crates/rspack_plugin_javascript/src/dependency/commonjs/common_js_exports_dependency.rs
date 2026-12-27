use std::borrow::Cow;

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, AsModuleDependency, ConnectionState, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyId, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ExportNameOrSpec, ExportSpec, ExportsInfoArtifact,
  ExportsOfExportsSpec, ExportsSpec, InitFragmentExt, InitFragmentKey, InitFragmentStage, Module,
  ModuleCodeTemplate, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, NormalInitFragment,
  RuntimeGlobals, RuntimeSpec, SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource,
  UsedName, property_access,
};
use rspack_hash::RspackHasher;
use rspack_util::{concat_string, json_stringify_str};

use super::common_js_dependency_helpers::{is_worker_entry_this, update_worker_entry_this_hash};
use crate::{Atom, dependency::commonjs::OBJECT_PROTOTYPE_METHODS};

#[cacheable]
#[derive(Debug, Clone, Copy)]
pub enum ExportsBase {
  Exports,
  ModuleExports,
  This,
  DefinePropertyExports,
  DefinePropertyModuleExports,
  DefinePropertyThis,
}

impl ExportsBase {
  pub(super) fn render(
    self,
    module: &dyn Module,
    runtime_template: &mut ModuleCodeTemplate,
    is_worker_entry: bool,
  ) -> Cow<'static, str> {
    match self {
      Self::Exports | Self::DefinePropertyExports => {
        Cow::Borrowed(runtime_template.render_exports_argument(module.get_exports_argument()))
      }
      Self::ModuleExports | Self::DefinePropertyModuleExports => Cow::Owned(concat_string!(
        runtime_template.render_module_argument(module.get_module_argument()),
        ".exports"
      )),
      Self::This | Self::DefinePropertyThis => Cow::Owned(if is_worker_entry {
        runtime_template.render_runtime_globals(&RuntimeGlobals::GLOBAL)
      } else {
        runtime_template.render_this_exports()
      }),
    }
  }

  pub const fn is_exports(&self) -> bool {
    matches!(self, Self::Exports | Self::DefinePropertyExports)
  }

  pub const fn is_module_exports(&self) -> bool {
    matches!(
      self,
      Self::ModuleExports | Self::DefinePropertyModuleExports
    )
  }

  pub const fn is_this(&self) -> bool {
    matches!(self, Self::This | Self::DefinePropertyThis)
  }

  pub const fn is_expression(&self) -> bool {
    matches!(self, Self::Exports | Self::ModuleExports | Self::This)
  }

  pub const fn is_define_property(&self) -> bool {
    matches!(
      self,
      Self::DefinePropertyExports | Self::DefinePropertyModuleExports | Self::DefinePropertyThis
    )
  }
}

#[cacheable]
#[derive(Debug)]
pub struct CommonJsExportsDependency {
  id: DependencyId,
  range: DependencyRange,
  value_range: Option<DependencyRange>,
  base: ExportsBase,
  #[cacheable(with=AsVec<AsPreset>)]
  names: Vec<Atom>,
  /// The assigned value is a function that never observes its `this` value,
  /// so importers may call it without the `(0, fn)()` wrapper.
  this_free: bool,
  pub(crate) may_have_getter: bool,
}

impl CommonJsExportsDependency {
  pub fn new(
    range: DependencyRange,
    value_range: Option<DependencyRange>,
    base: ExportsBase,
    names: Vec<Atom>,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      range,
      value_range,
      base,
      names,
      this_free: false,
      may_have_getter: false,
    }
  }

  pub fn accessor_name(&self) -> Option<&Atom> {
    self.may_have_getter.then(|| &self.names[0])
  }

  pub(crate) fn set_this_free(&mut self) {
    self.this_free = true;
  }
}

#[cacheable_dyn]
impl Dependency for CommonJsExportsDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::CommonJS
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::CjsExports
  }

  fn get_exports(
    &self,
    _mg: &ModuleGraph,
    _mg_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    let name = self.names[0].clone();
    let vec = vec![ExportNameOrSpec::ExportSpec(ExportSpec {
      // We can't mangle names that are in an empty object because one could access the prototype property
      // when export isn't set yet. It's different for different targets. so here we only list common properties.
      // Check out test case `configCases/mangle/mangle-with-object-prop`
      can_mangle: Some(!OBJECT_PROTOTYPE_METHODS.contains(&name.as_str())),
      name,
      this_free: self.this_free.then_some(true),
      ..Default::default()
    })];
    Some(ExportsSpec {
      exports: ExportsOfExportsSpec::Names(vec),
      ..Default::default()
    })
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::False
  }

  // A CommonJS export write (`exports.foo = ...`) points back at this same
  // module; it does not evaluate another module, so it must not contribute
  // `Active(true)` to the module-evaluation side-effect state on its own.
  // Actual RHS side effects are still captured by the parser side-effects
  // bailout (see SideEffectsParserPlugin). Without this, a module whose body is
  // only export assignments could never be tree-shaken even when unused.
  fn get_module_evaluation_side_effects_state(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
    _connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    ConnectionState::Active(false)
  }
}

impl AsModuleDependency for CommonJsExportsDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for CommonJsExportsDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(CommonJsExportsDependencyTemplate::template_type())
  }

  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &rspack_core::Compilation,
    runtime: Option<&RuntimeSpec>,
  ) {
    if !self.base.is_this() {
      return;
    }
    update_worker_entry_this_hash(&self.id, hasher, compilation, runtime);
  }
}

impl AsContextDependency for CommonJsExportsDependency {}

#[derive(Debug, Clone, Default)]
pub struct CommonJsExportsDependencyTemplate;

impl CommonJsExportsDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::CjsExports)
  }
}

impl DependencyTemplate for CommonJsExportsDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<CommonJsExportsDependency>()
      .expect(
        "CommonJsExportsDependencyTemplate should only be used for CommonJsExportsDependency",
      );

    let TemplateContext {
      compilation,
      module,
      runtime,
      init_fragments,
      runtime_template,
      ..
    } = code_generatable_context;

    let is_worker_entry =
      dep.base.is_this() && is_worker_entry_this(compilation, module.identifier(), *runtime);

    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(&module.identifier());
    let used = if is_worker_entry {
      Some(UsedName::Normal(dep.names.as_slice().into()))
    } else {
      exports_info.get_used_name(&compilation.exports_info_artifact, *runtime, &dep.names)
    };

    let base = dep.base.render(*module, runtime_template, is_worker_entry);

    if dep.base.is_expression() {
      if let Some(UsedName::Normal(used)) = used {
        source.replace(
          dep.range.start,
          dep.range.end,
          concat_string!(base, property_access(used, 0)),
          None,
        );
      } else {
        // Export a inlinable const from cjs is not possible for now but we compat it here
        let is_inlined = matches!(used, Some(UsedName::Inlined(_)));
        let placeholder_var = concat_string!(
          "__rspack_",
          if is_inlined { "inlined" } else { "unused" },
          "_export"
        );
        source.replace(
          dep.range.start,
          dep.range.end,
          placeholder_var.clone(),
          None,
        );
        init_fragments.push(
          NormalInitFragment::new(
            concat_string!("var ", placeholder_var, ";\n"),
            InitFragmentStage::StageConstants,
            0,
            InitFragmentKey::CommonJsExports(placeholder_var),
            None,
          )
          .boxed(),
        );
      }
    } else if dep.base.is_define_property() {
      if let Some(value_range) = &dep.value_range {
        if let Some(UsedName::Normal(used)) = used {
          if !used.is_empty() {
            source.replace(
              dep.range.start,
              value_range.start,
              concat_string!(
                "Object.defineProperty(",
                base,
                property_access(used[0..used.len() - 1].iter(), 0),
                ", ",
                json_stringify_str(used.last().expect("Unexpected render define property base")),
                ", ("
              ),
              None,
            );
            source.replace_static(value_range.end, dep.range.end, "))", None);
          } else {
            panic!("Unexpected base type");
          }
        } else {
          init_fragments.push(
            NormalInitFragment::new(
              "var __rspack_unused_export;\n".to_string(),
              InitFragmentStage::StageConstants,
              0,
              InitFragmentKey::CommonJsExports("__rspack_unused_export".to_owned()),
              None,
            )
            .boxed(),
          );
          source.replace_static(
            dep.range.start,
            value_range.start,
            "__rspack_unused_export = (",
            None,
          );
          source.replace_static(value_range.end, dep.range.end, ")", None);
        }
      } else {
        panic!("Define property need value range");
      }
    } else {
      panic!("Unexpected base type");
    }
  }
}
