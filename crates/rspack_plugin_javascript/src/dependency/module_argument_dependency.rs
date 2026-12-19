use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  Compilation, DependencyCodeGeneration, DependencyLocation, DependencyRange, DependencyTemplate,
  DependencyTemplateType, RuntimeGlobals, RuntimeSpec, TemplateContext, TemplateReplaceSource,
};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::concat_string;

#[cacheable]
#[derive(Debug)]
pub struct ModuleArgumentDependency {
  id: Option<String>,
  range: DependencyRange,
  loc: Option<DependencyLocation>,
}

impl ModuleArgumentDependency {
  pub fn new(id: Option<String>, range: DependencyRange, loc: Option<DependencyLocation>) -> Self {
    Self { id, range, loc }
  }
}

impl RspackHash for ModuleArgumentDependency {
  fn hash(&self, state: &mut RspackHasher) {
    "range".hash(state);
    self.range.hash(state);
    if let Some(id) = &self.id {
      "id".hash(state);
      id.hash(state);
    }

    match self.id.as_deref() {
      Some("id") => {
        "runtime_requirements".hash(state);
        RuntimeGlobals::MODULE_ID.hash(state);
      }
      Some("loaded") => {
        "runtime_requirements".hash(state);
        RuntimeGlobals::MODULE_LOADED.hash(state);
      }
      Some("hot" | "hot.accept" | "hot.decline") => {
        "runtime_requirements".hash(state);
        RuntimeGlobals::MODULE.hash(state);
      }
      _ => {}
    }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ModuleArgumentDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ModuleArgumentDependencyTemplate::template_type())
  }

  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    _compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    RspackHash::hash(self, hasher);
  }
}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ModuleArgumentDependencyTemplate;

impl ModuleArgumentDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Custom("ModuleArgumentDependency")
  }
}

impl DependencyTemplate for ModuleArgumentDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ModuleArgumentDependency>()
      .expect("ModuleArgumentDependencyTemplate should be used for ModuleArgumentDependency");

    let TemplateContext {
      module,
      runtime_template,
      ..
    } = code_generatable_context;

    let module_argument = runtime_template.render_module_argument(module.get_module_argument());

    if let Some(id) = &dep.id {
      match id.as_str() {
        "id" => runtime_template
          .runtime_requirements_mut()
          .insert(RuntimeGlobals::MODULE_ID),
        "loaded" => runtime_template
          .runtime_requirements_mut()
          .insert(RuntimeGlobals::MODULE_LOADED),
        _ => {}
      };

      match (module_argument, id.as_str()) {
        ("module", "id") => {
          source.replace_static(dep.range.start, dep.range.end, "module.id", None)
        }
        ("module", "loaded") => {
          source.replace_static(dep.range.start, dep.range.end, "module.loaded", None)
        }
        _ => source.replace(
          dep.range.start,
          dep.range.end,
          concat_string!(module_argument, ".", id),
          None,
        ),
      }
    } else {
      source.replace_static(dep.range.start, dep.range.end, module_argument, None);
    }
  }
}
