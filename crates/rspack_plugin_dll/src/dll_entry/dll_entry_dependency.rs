use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AffectType, AsContextDependency, AsDependencyCodeGeneration, Context, Dependency, DependencyId,
  DependencyType, ModuleDependency,
};

use crate::DllEntryPluginOptions;

#[cacheable]
#[derive(Debug)]
pub struct DllEntryDependency {
  pub context: Context,

  pub entries: Vec<String>,

  // TODO: The fields `name` for serialize & deserialize.
  pub name: String,

  id: DependencyId,
}

impl DllEntryDependency {
  pub fn new(dll_entry_plugin_options: &DllEntryPluginOptions) -> Self {
    let DllEntryPluginOptions {
      context,
      entries,
      name,
    } = dll_entry_plugin_options.clone();

    Self {
      context,
      entries,
      name,
      id: DependencyId::new(),
    }
  }
}

// It would not create module by rspack,if dependency is not ModuleDependency.
// So we impl ModuleDependency for [DllEntryDependency]
#[cacheable_dyn]
impl ModuleDependency for DllEntryDependency {
  fn request(&self) -> &rspack_core::Request {
    static REQUEST: std::sync::LazyLock<rspack_core::Request> =
      std::sync::LazyLock::new(|| rspack_core::Request::raw("dll main"));
    &REQUEST
  }
}

#[cacheable_dyn]
impl Dependency for DllEntryDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn could_affect_referencing_module(&self) -> AffectType {
    AffectType::Transitive
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::DllEntry
  }
}

impl AsContextDependency for DllEntryDependency {}

impl AsDependencyCodeGeneration for DllEntryDependency {}
