use std::{
  any::Any,
  fmt::{self, Debug},
  ops::{Deref, DerefMut},
  sync::{Arc, OnceLock, UniqueArc, Weak},
};

use rspack_cacheable::{
  cacheable_dyn,
  rkyv::{
    Archive, ArchiveUnsized, Deserialize, Place, Serialize,
    rancor::Fallible,
    rc::{ArcFlavor, ArchivedRc, RcResolver},
  },
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_error::Diagnostic;
use rspack_location::DependencyLocation;
use rspack_util::ext::AsAny;

use super::{
  DependencyCategory, DependencyId, DependencyRange, DependencyType, ExportsSpec,
  dependency_template::AsDependencyCodeGeneration, module_dependency::*,
};
use crate::{
  AsContextDependency, ConnectionState, Context, ExportsInfoArtifact, ForwardId, ImportAttributes,
  ImportPhase, JavascriptParserUrl, LazyRole, Module, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, ModuleLayer, ReferencedExport, RuntimeSpecRef, SideEffectsStateArtifact,
  create_exports_object_referenced,
};

#[derive(Debug, Clone, Copy)]
pub enum AffectType {
  True,
  False,
  Transitive,
}

/// Module-scoped state shared while collecting diagnostics from its dependencies.
#[derive(Debug, Default)]
pub struct DependencyDiagnosticsContext {
  module_source: OnceLock<Option<Arc<str>>>,
}

impl DependencyDiagnosticsContext {
  fn get_or_init_module_source(&self, init: impl FnOnce() -> Option<Arc<str>>) -> Option<Arc<str>> {
    self.module_source.get_or_init(init).clone()
  }

  /// Lazily materialize the module source once and share it across its diagnostics.
  pub fn module_source(&self, module: &dyn Module) -> Option<Arc<str>> {
    self.get_or_init_module_source(|| {
      module
        .build_result()
        .source
        .as_ref()
        .map(|source| source.source().into_string_lossy().into())
    })
  }
}

#[cacheable_dyn]
pub trait Dependency:
  AsDependencyCodeGeneration + AsContextDependency + AsModuleDependency + AsAny + Send + Sync + Debug
{
  fn id(&self) -> &DependencyId;

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Unknown
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::Unknown
  }

  /// Whether this dependency should be excluded when a global entry include is applied to an
  /// async entrypoint.
  fn skip_async_entrypoints(&self) -> bool {
    false
  }

  fn url_mode(&self) -> Option<JavascriptParserUrl> {
    None
  }

  // get issuer context
  fn get_context(&self) -> Option<&Context> {
    None
  }

  // get issuer layer
  fn get_layer(&self) -> Option<&ModuleLayer> {
    None
  }

  fn get_phase(&self) -> ImportPhase {
    ImportPhase::Evaluation
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    None
  }

  fn get_exports(
    &self,
    _mg: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    None
  }

  fn get_module_evaluation_side_effects_state(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
    _connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    ConnectionState::Active(true)
  }

  fn loc(&self) -> Option<DependencyLocation> {
    None
  }

  fn range(&self) -> Option<DependencyRange> {
    None
  }

  fn source_order(&self) -> Option<i32> {
    None
  }

  fn resource_identifier(&self) -> Option<&str> {
    None
  }

  fn get_diagnostics(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _context: &DependencyDiagnosticsContext,
  ) -> Option<Vec<Diagnostic>> {
    None
  }

  fn get_referenced_exports(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<RuntimeSpecRef<'_>>,
  ) -> Vec<ReferencedExport> {
    create_exports_object_referenced()
  }

  fn could_affect_referencing_module(&self) -> AffectType;

  /// Whether this dependency carries a module executor result used to create
  /// its referenced module. Rebuilding the producer must refresh the result
  /// and recreate that module.
  fn is_module_executor_result(&self) -> bool {
    false
  }

  fn forward_id(&self) -> ForwardId {
    ForwardId::All
  }

  /// Static classification used when collecting a side-effect-free module's reexports.
  /// Whether the dependency is currently deferred belongs to the module graph.
  fn lazy_role(&self) -> Option<LazyRole> {
    None
  }

  fn forwards_this_free(&self) -> bool {
    true
  }
}

impl dyn Dependency + '_ {
  pub fn downcast_ref<D: Any>(&self) -> Option<&D> {
    self.as_any().downcast_ref::<D>()
  }

  pub fn downcast_mut<D: Any>(&mut self) -> Option<&mut D> {
    self.as_any_mut().downcast_mut::<D>()
  }

  pub fn is<D: Any>(&self) -> bool {
    self.downcast_ref::<D>().is_some()
  }
}

/// A dependency with unique ownership while it is being constructed.
///
/// Unlike `Box<dyn Dependency>`, this uses the same allocation layout as [`DependencyRef`], so
/// publishing it into the module graph does not reallocate or move the dependency.
pub struct UniqueDependency(UniqueArc<dyn Dependency>);

impl UniqueDependency {
  #[inline(never)]
  pub fn new<D: Dependency + 'static>(dependency: D) -> Self {
    Self(UniqueArc::new(dependency))
  }

  pub fn shareable(self) -> DependencyRef {
    DependencyRef(UniqueArc::into_arc(self.0))
  }
}

impl Debug for UniqueDependency {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    Debug::fmt(self.as_ref(), f)
  }
}

impl Deref for UniqueDependency {
  type Target = dyn Dependency;

  fn deref(&self) -> &Self::Target {
    &*self.0
  }
}

impl DerefMut for UniqueDependency {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut *self.0
  }
}

impl AsRef<dyn Dependency> for UniqueDependency {
  fn as_ref(&self) -> &(dyn Dependency + 'static) {
    &*self.0
  }
}

impl AsMut<dyn Dependency> for UniqueDependency {
  fn as_mut(&mut self) -> &mut (dyn Dependency + 'static) {
    &mut *self.0
  }
}

/// Compatibility name for dependency construction sites. The backing allocation is a
/// [`UniqueArc`], not a `Box`.
pub type BoxDependency = UniqueDependency;

/// A shared dependency published into the module graph.
#[repr(transparent)]
pub struct DependencyRef(Arc<dyn Dependency>);

/// A non-owning weak reference to a [`DependencyRef`].
#[derive(Debug, Clone)]
#[repr(transparent)]
pub struct WeakDependencyRef(Weak<dyn Dependency>);

impl WeakDependencyRef {
  pub fn upgrade(&self) -> Option<DependencyRef> {
    self.0.upgrade().map(DependencyRef)
  }
}

impl DependencyRef {
  /// Parser construction may mutate a dependency until its reference is published.
  pub(crate) fn get_mut(&mut self) -> Option<&mut (dyn Dependency + 'static)> {
    Arc::get_mut(&mut self.0)
  }

  pub fn new<D: Dependency + 'static>(dependency: D) -> Self {
    UniqueDependency::new(dependency).shareable()
  }

  pub fn downgrade(&self) -> WeakDependencyRef {
    WeakDependencyRef(Arc::downgrade(&self.0))
  }
}

impl From<UniqueDependency> for DependencyRef {
  fn from(dependency: UniqueDependency) -> Self {
    dependency.shareable()
  }
}

impl Clone for DependencyRef {
  fn clone(&self) -> Self {
    Self(self.0.clone())
  }
}

impl Debug for DependencyRef {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    Debug::fmt(self.as_ref(), f)
  }
}

impl Deref for DependencyRef {
  type Target = dyn Dependency;

  fn deref(&self) -> &Self::Target {
    &*self.0
  }
}

impl AsRef<dyn Dependency> for DependencyRef {
  fn as_ref(&self) -> &(dyn Dependency + 'static) {
    self.0.as_ref()
  }
}

impl Archive for DependencyRef {
  type Archived = ArchivedRc<<dyn Dependency as ArchiveUnsized>::Archived, ArcFlavor>;
  type Resolver = RcResolver;

  fn resolve(&self, resolver: Self::Resolver, out: Place<Self::Archived>) {
    self.0.resolve(resolver, out);
  }
}

impl<S> Serialize<S> for DependencyRef
where
  Arc<dyn Dependency>: Serialize<S>,
  S: Fallible + ?Sized,
{
  fn serialize(&self, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    self.0.serialize(serializer)
  }
}

impl<D> Deserialize<DependencyRef, D>
  for ArchivedRc<<dyn Dependency as ArchiveUnsized>::Archived, ArcFlavor>
where
  Self: Deserialize<Arc<dyn Dependency>, D>,
  D: Fallible + ?Sized,
{
  fn deserialize(&self, deserializer: &mut D) -> Result<DependencyRef, D::Error> {
    <Self as Deserialize<Arc<dyn Dependency>, D>>::deserialize(self, deserializer)
      .map(DependencyRef)
  }
}
