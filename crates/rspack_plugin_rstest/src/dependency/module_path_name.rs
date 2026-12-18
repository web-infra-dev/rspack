use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsModuleDependency, DependencyCodeGeneration, DependencyTemplate,
  DependencyTemplateType, DependencyType, InitFragmentExt, InitFragmentKey, InitFragmentStage,
  NormalInitFragment, NormalModule, TemplateContext, TemplateReplaceSource,
};
use rspack_util::json_stringify_str;

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameType {
  DirName,
  FileName,
}

#[cacheable]
#[derive(Debug)]
pub struct ModulePathNameDependency {
  r#type: NameType,
}

impl ModulePathNameDependency {
  pub fn new(r#type: NameType) -> Self {
    Self { r#type }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ModulePathNameDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ModulePathNameDependencyTemplate::template_type())
  }
}

impl AsModuleDependency for ModulePathNameDependency {}
impl AsContextDependency for ModulePathNameDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ModulePathNameDependencyTemplate;

impl ModulePathNameDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::RstestModulePath)
  }
}

impl DependencyTemplate for ModulePathNameDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    _source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let TemplateContext {
      module,
      init_fragments,
      ..
    } = code_generatable_context;

    let Some(m) = module.downcast_ref::<NormalModule>() else {
      return;
    };
    let Some(resource_path) = m.resource_resolved_data().path() else {
      return;
    };

    let dep = dep
      .as_any()
      .downcast_ref::<ModulePathNameDependency>()
      .expect("ModulePathNameDependencyTemplate can only be applied to ModulePathNameDependency");

    let (var_name, path) = match dep.r#type {
      NameType::FileName => ("__filename", resource_path.as_str()),
      NameType::DirName => {
        let Some(parent_path) = resource_path.parent() else {
          return;
        };
        ("__dirname", parent_path.as_str())
      }
    };

    let init = NormalInitFragment::new(
      format!("const {var_name} = {};\n", json_stringify_str(path)),
      InitFragmentStage::StageConstants,
      0,
      InitFragmentKey::Const(format!("rstest {var_name} {}", m.id())),
      None,
    );
    init_fragments.push(init.boxed());
  }
}
