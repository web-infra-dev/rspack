use std::{collections::hash_map::Entry, fmt::Debug, sync::Arc};

use either::Either;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsInner, AsMap, AsPreset, AsVec},
};
use rspack_collections::IdentifierMap;
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_intern::{Atom, AtomSet};
use rspack_sources::BoxSource;
use rspack_util::{
  ext::{AsAny, IntoAny},
  sort::SortExt,
};
use rustc_hash::FxHashMap as HashMap;

use crate::{
  ArchivedCodeGenerationDataConcatenationScopeOutput, ArtifactExt, AssetInfo, BindingCell,
  ChunkInitFragments, CodeGenerationDataConcatenationScopeOutput, ConcatenationScope,
  ModuleIdentifier, OutputOptions, RuntimeGlobals, RuntimeNames, RuntimeSpec, RuntimeSpecMap,
  SourceType, TinyBitSet, incremental::IncrementalPasses,
};

#[cacheable]
#[derive(Debug)]
pub struct CodeGenerationDataUrl {
  inner: String,
}

impl CodeGenerationDataUrl {
  pub fn new(inner: String) -> Self {
    Self { inner }
  }

  pub fn inner(&self) -> &str {
    &self.inner
  }
}

// For performance, mark the js modules containing AUTO_PUBLIC_PATH_PLACEHOLDER
#[cacheable]
#[derive(Debug)]
pub struct CodeGenerationPublicPathAutoReplace(pub bool);

#[cacheable]
#[derive(Debug)]
pub struct URLStaticMode;

#[cacheable]
#[derive(Debug)]
pub struct CodeGenerationDataFilename {
  filename: String,
  public_path: String,
}

impl CodeGenerationDataFilename {
  pub fn new(filename: String, public_path: String) -> Self {
    Self {
      filename,
      public_path,
    }
  }

  pub fn filename(&self) -> &str {
    &self.filename
  }

  pub fn public_path(&self) -> &str {
    &self.public_path
  }
}

#[cacheable]
#[derive(Debug)]
pub struct CodeGenerationDataAssetInfo {
  inner: AssetInfo,
}

impl CodeGenerationDataAssetInfo {
  pub fn new(inner: AssetInfo) -> Self {
    Self { inner }
  }

  pub fn inner(&self) -> &AssetInfo {
    &self.inner
  }
}

#[cacheable]
/// Describes a chunk-level default import referenced by a non-concatenated asset module.
#[derive(Clone, Debug)]
pub struct CodeGenerationDataPreservedAssetImport {
  request: String,
  #[cacheable(with=AsPreset)]
  binding: Atom,
}

impl CodeGenerationDataPreservedAssetImport {
  pub fn new(request: String, binding: Atom) -> Self {
    Self { request, binding }
  }

  pub fn request(&self) -> &str {
    &self.request
  }

  pub fn binding(&self) -> &Atom {
    &self.binding
  }
}

impl RspackHash for CodeGenerationDataPreservedAssetImport {
  fn hash(&self, state: &mut RspackHasher) {
    "preserved asset import".hash(state);
    self.request.hash(state);
  }
}

#[cacheable]
#[derive(Debug)]
pub struct CodeGenerationDataTopLevelDeclarations {
  #[cacheable(with=AsVec<AsPreset>)]
  inner: AtomSet,
}

impl CodeGenerationDataTopLevelDeclarations {
  pub fn new(inner: AtomSet) -> Self {
    Self { inner }
  }

  pub fn inner(&self) -> &AtomSet {
    &self.inner
  }
}

#[cacheable_dyn]
pub trait CodeGenerationDataItem: Debug + AsAny + IntoAny + Send + Sync {
  fn update_hash(&self, _names: &RuntimeNames, _hasher: &mut RspackHasher) {}
}

#[cacheable]
#[derive(Debug, Default)]
pub struct CodeGenerationDataChunkInitFragments {
  inner: ChunkInitFragments,
}

impl CodeGenerationDataChunkInitFragments {
  pub fn inner(&self) -> &ChunkInitFragments {
    &self.inner
  }

  pub fn inner_mut(&mut self) -> &mut ChunkInitFragments {
    &mut self.inner
  }
}

impl From<ChunkInitFragments> for CodeGenerationDataChunkInitFragments {
  fn from(inner: ChunkInitFragments) -> Self {
    Self { inner }
  }
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataUrl {}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationPublicPathAutoReplace {}

#[cacheable_dyn]
impl CodeGenerationDataItem for URLStaticMode {}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataFilename {}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataAssetInfo {}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataPreservedAssetImport {
  fn update_hash(&self, _names: &RuntimeNames, hasher: &mut RspackHasher) {
    RspackHash::hash(self, hasher);
  }
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataTopLevelDeclarations {}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataChunkInitFragments {
  fn update_hash(&self, names: &RuntimeNames, hasher: &mut RspackHasher) {
    // Match the RspackHash encoding of a vector.
    hasher.write(b"[");
    for (i, fragment) in self.inner.iter().enumerate() {
      if i != 0 {
        hasher.write(b",");
      }
      fragment.update_hash(names, hasher);
    }
    hasher.write(b"]");
  }
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataConcatenationScopeOutput {}

#[cacheable]
#[derive(Debug, Default)]
pub struct CodeGenerationData {
  inner: Vec<Box<dyn CodeGenerationDataItem>>,
}

impl CodeGenerationData {
  pub fn insert<T: CodeGenerationDataItem + 'static>(&mut self, item: T) -> Option<T> {
    if let Some(index) = self
      .inner
      .iter()
      .position(|item| item.as_ref().as_any().is::<T>())
    {
      let old = std::mem::replace(&mut self.inner[index], Box::new(item));
      old.into_any().downcast::<T>().ok().map(|item| *item)
    } else {
      self.inner.push(Box::new(item));
      None
    }
  }

  pub fn get<T: CodeGenerationDataItem + 'static>(&self) -> Option<&T> {
    self
      .inner
      .iter()
      .find_map(|item| item.as_ref().as_any().downcast_ref::<T>())
  }

  pub fn get_mut<T: CodeGenerationDataItem + 'static>(&mut self) -> Option<&mut T> {
    self
      .inner
      .iter_mut()
      .find_map(|item| item.as_mut().as_any_mut().downcast_mut::<T>())
  }

  pub fn contains<T: CodeGenerationDataItem + 'static>(&self) -> bool {
    self.get::<T>().is_some()
  }

  pub fn len(&self) -> usize {
    self.inner.len()
  }

  pub fn is_empty(&self) -> bool {
    self.inner.is_empty()
  }

  pub fn update_hash(&self, names: &RuntimeNames, hasher: &mut RspackHasher) {
    for item in &self.inner {
      item.update_hash(names, hasher);
    }
  }
}

#[cacheable]
#[derive(Debug, Default)]
struct CodeGenerationResultInner {
  #[cacheable(with=AsInner<AsMap<AsCacheable, AsPreset>>)]
  sources: BindingCell<HashMap<SourceType, BoxSource>>,
  /// [definition in webpack](https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/Module.js#L75)
  data: CodeGenerationData,
  runtime_requirements: RuntimeGlobals,
  hash: Option<RspackHashDigest>,
}

/// Immutable code generation output constructed by [`CodeGenerationResultBuilder`].
#[cacheable]
#[derive(Debug, Clone)]
pub struct CodeGenerationResult {
  value: Arc<CodeGenerationResultInner>,
}

impl CodeGenerationResult {
  pub fn sources(&self) -> &HashMap<SourceType, BoxSource> {
    &self.value.sources
  }

  pub fn sources_cell(&self) -> &BindingCell<HashMap<SourceType, BoxSource>> {
    &self.value.sources
  }

  pub fn data(&self) -> &CodeGenerationData {
    &self.value.data
  }

  pub fn runtime_requirements(&self) -> &RuntimeGlobals {
    &self.value.runtime_requirements
  }

  pub fn hash(&self) -> Option<&RspackHashDigest> {
    self.value.hash.as_ref()
  }

  pub fn get(&self, source_type: &SourceType) -> Option<&BoxSource> {
    self.value.sources.get(source_type)
  }

  fn has_same_value(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.value, &other.value)
  }
}

/// Mutable state used to construct a [`CodeGenerationResult`].
#[derive(Debug, Default)]
pub struct CodeGenerationResultBuilder {
  value: CodeGenerationResultInner,
}

impl CodeGenerationResultBuilder {
  pub fn sources(&self) -> &HashMap<SourceType, BoxSource> {
    &self.value.sources
  }

  pub fn data(&self) -> &CodeGenerationData {
    &self.value.data
  }

  pub fn data_mut(&mut self) -> &mut CodeGenerationData {
    &mut self.value.data
  }

  pub fn runtime_requirements(&self) -> &RuntimeGlobals {
    &self.value.runtime_requirements
  }

  pub fn runtime_requirements_mut(&mut self) -> &mut RuntimeGlobals {
    &mut self.value.runtime_requirements
  }

  pub fn get(&self, source_type: &SourceType) -> Option<&BoxSource> {
    self.value.sources.get(source_type)
  }

  pub fn add(&mut self, source_type: SourceType, generation_result: BoxSource) {
    let result = self.value.sources.insert(source_type, generation_result);
    debug_assert!(result.is_none());
  }

  pub fn set_hash(&mut self, output: &OutputOptions, names: &RuntimeNames) {
    let mut hasher = RspackHasher::with_salt(&output.hash_function, &output.hash_salt);
    for (source_type, source) in self.value.sources.as_ref() {
      source_type.hash(&mut hasher);
      std::hash::Hash::hash(source, &mut hasher);
    }
    self.value.data.update_hash(names, &mut hasher);
    self.value.runtime_requirements.hash(&mut hasher);
    self.value.hash = Some(hasher.digest(&output.hash_digest));
  }

  /// Concatenated modules already encode the generated module bodies into
  /// `ConcatenatedModule::get_runtime_hash`, so we can reuse that digest here
  /// and only mix in codegen-specific metadata instead of hashing the large
  /// concatenated source again.
  pub fn set_hash_for_concatenated_module(
    &mut self,
    runtime_hash: &RspackHashDigest,
    output: &OutputOptions,
    names: &RuntimeNames,
  ) {
    let mut hasher = RspackHasher::with_salt(&output.hash_function, &output.hash_salt);
    runtime_hash.hash(&mut hasher);
    for source_type in self.value.sources.as_ref().keys() {
      source_type.hash(&mut hasher);
    }
    self.value.data.update_hash(names, &mut hasher);
    self.value.runtime_requirements.hash(&mut hasher);
    self.value.hash = Some(hasher.digest(&output.hash_digest));
  }

  pub fn build(self) -> CodeGenerationResult {
    CodeGenerationResult {
      value: Arc::new(self.value),
    }
  }
}

#[derive(Debug)]
pub struct CodeGenerationResults {
  storage: CodeGenerationResultStorage,
  /// The runtime names the stored runtimes belong to, kept so lookups that only
  /// have the results can still resolve a runtime name.
  runtime_names: Arc<RuntimeNames>,
}

type CodegenCell = BindingCell<CodeGenerationResult>;

#[derive(Debug)]
enum CodeGenerationResultStorage {
  Uniform {
    runtime: Option<TinyBitSet>,
    rows: IdentifierMap<CodegenCell>,
  },
  Mixed(IdentifierMap<RuntimeSpecMap<CodegenCell>>),
}

/// A borrowed module row, irrespective of how the artifact stores its runtime keys.
pub struct CodeGenerationModuleResults<'a>(
  Either<(&'a TinyBitSet, &'a CodegenCell), &'a RuntimeSpecMap<CodegenCell>>,
);

impl<'a> CodeGenerationModuleResults<'a> {
  pub fn iter(&self) -> impl Iterator<Item = (&'a TinyBitSet, &'a CodegenCell)> {
    match self.0 {
      Either::Left(row) => Either::Left(std::iter::once(row)),
      Either::Right(row) => Either::Right(row.iter()),
    }
  }

  pub fn values(&self) -> std::slice::Iter<'a, CodegenCell> {
    match self.0 {
      Either::Left((_, value)) => std::slice::from_ref(value).iter(),
      Either::Right(row) => row.values(),
    }
  }

  fn get(&self, runtime: &RuntimeSpec) -> Option<&'a CodegenCell> {
    match self.0 {
      Either::Left((bits, value)) => (bits == runtime.bits()).then_some(value),
      Either::Right(row) => row.get(runtime),
    }
  }
}

impl ArtifactExt for CodeGenerationResults {
  const PASS: IncrementalPasses = IncrementalPasses::MODULES_CODEGEN;
}

impl CodeGenerationResults {
  pub fn new(runtime_names: Arc<RuntimeNames>) -> Self {
    Self {
      storage: CodeGenerationResultStorage::Uniform {
        runtime: None,
        rows: Default::default(),
      },
      runtime_names,
    }
  }

  pub(crate) fn reserve(&mut self, additional: usize) {
    match &mut self.storage {
      CodeGenerationResultStorage::Uniform { rows, .. } => rows.reserve(additional),
      CodeGenerationResultStorage::Mixed(rows) => rows.reserve(additional),
    }
  }

  pub fn is_empty(&self) -> bool {
    match &self.storage {
      CodeGenerationResultStorage::Uniform { rows, .. } => rows.is_empty(),
      CodeGenerationResultStorage::Mixed(rows) => rows.is_empty(),
    }
  }

  pub fn insert(
    &mut self,
    module_identifier: ModuleIdentifier,
    codegen_res: CodeGenerationResult,
    runtimes: impl IntoIterator<Item = TinyBitSet>,
  ) {
    for runtime in runtimes {
      self.add(
        module_identifier,
        runtime,
        BindingCell::from(codegen_res.clone()),
      );
    }
  }

  pub fn remove(&mut self, module_identifier: &ModuleIdentifier) -> Option<()> {
    match &mut self.storage {
      CodeGenerationResultStorage::Uniform { runtime, rows } => {
        let result = rows.remove(module_identifier).map(|_| ());
        if rows.is_empty() {
          *runtime = None;
        }
        result
      }
      CodeGenerationResultStorage::Mixed(rows) => rows.remove(module_identifier).map(|_| ()),
    }
  }

  pub fn get(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> &BindingCell<CodeGenerationResult> {
    self
      .try_get(module_identifier, runtime)
      .unwrap_or_else(|error| {
        panic!("{error}");
      })
  }

  pub fn try_get(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> rspack_error::Result<&BindingCell<CodeGenerationResult>> {
    let entry = self
      .module_results(module_identifier)
      .ok_or_else(|| self.missing_module(module_identifier))?;

    if let Some(runtime) = runtime {
      return entry.get(runtime).ok_or_else(|| {
        let requested = self.runtime_names.sorted_names(runtime.bits());
        let mut available = entry
          .iter()
          .map(|(bits, _)| self.runtime_names.sorted_names(bits))
          .collect::<Vec<_>>();
        available.sort_introsort();
        rspack_error::error!(
          "No code generation result for {module_identifier} with runtime {requested:?}. Available runtimes: {available:?}"
        )
      });
    }

    let mut values = entry.values();
    let result = values
      .next()
      .ok_or_else(|| rspack_error::error!("Expected value exists"))?;
    if values.any(|other| !result.has_same_value(other)) {
      return Err(rspack_error::error!(
        "No unique code generation entry for unspecified runtime for {module_identifier} "
      ));
    }
    Ok(result)
  }

  /**
   * This API should be used carefully, it will return one of the code generation result,
   * make sure the module has the same code generation result for all runtimes.
   */
  pub fn get_one(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> &BindingCell<CodeGenerationResult> {
    self
      .module_results(module_identifier)
      .and_then(|entry| entry.values().next())
      .unwrap_or_else(|| panic!("No code generation result for {module_identifier}"))
  }

  fn add(
    &mut self,
    module_identifier: ModuleIdentifier,
    runtime: TinyBitSet,
    result: BindingCell<CodeGenerationResult>,
  ) {
    if let CodeGenerationResultStorage::Uniform {
      runtime: common,
      rows,
    } = &mut self.storage
    {
      if common.as_ref().is_none_or(|bits| bits == &runtime) {
        common.get_or_insert(runtime);
        rows.insert(module_identifier, result);
        return;
      }
      // Factor out the key only while every inserted row has exactly those bits.
      // Restore the original representation before inserting a different key;
      // move the existing results without touching their reflected values.
      let common = common.take().expect("a row has the common runtime");
      let mut mixed = IdentifierMap::with_capacity_and_hasher(rows.capacity(), Default::default());
      mixed.extend(std::mem::take(rows).into_iter().map(|(id, value)| {
        (
          id,
          RuntimeSpecMap::SingleEntry {
            runtime: common.clone(),
            value,
          },
        )
      }));
      self.storage = CodeGenerationResultStorage::Mixed(mixed);
    }
    let CodeGenerationResultStorage::Mixed(rows) = &mut self.storage else {
      unreachable!("insertion of a uniform row returns above")
    };
    match rows.entry(module_identifier) {
      Entry::Occupied(mut record) => {
        record.get_mut().set(runtime, result);
      }
      Entry::Vacant(record) => {
        let mut spec_map = RuntimeSpecMap::new();
        spec_map.set(runtime, result);
        record.insert(spec_map);
      }
    };
  }

  pub fn get_runtime_requirements(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> RuntimeGlobals {
    *self.get(module_identifier, runtime).runtime_requirements()
  }

  pub fn get_hash(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> Option<&RspackHashDigest> {
    let code_generation_result = self.get(module_identifier, runtime);

    code_generation_result.hash()
  }

  /// Visit known module hashes in caller order, matching the runtime once for a uniform artifact.
  pub fn for_each_hash<'a>(
    &'a self,
    runtime: &RuntimeSpec,
    modules: impl IntoIterator<Item = ModuleIdentifier>,
    mut visit: impl FnMut(ModuleIdentifier, Option<&'a RspackHashDigest>),
  ) {
    if let CodeGenerationResultStorage::Uniform {
      runtime: Some(common),
      rows,
    } = &self.storage
      && common == runtime.bits()
    {
      for module in modules {
        let result = rows
          .get(&module)
          .unwrap_or_else(|| panic!("{}", self.missing_module(&module)));
        visit(module, result.hash());
      }
    } else {
      for module in modules {
        visit(module, self.get_hash(&module, Some(runtime)));
      }
    }
  }

  #[cold]
  fn missing_module(&self, module: &ModuleIdentifier) -> rspack_error::Error {
    rspack_error::error!(
      "No code generation entry for {} (existing entries: {:?})",
      module,
      self.modules().map(|(id, _)| id).collect::<Vec<_>>()
    )
  }

  pub fn modules(
    &self,
  ) -> impl Iterator<Item = (&ModuleIdentifier, CodeGenerationModuleResults<'_>)> {
    match &self.storage {
      CodeGenerationResultStorage::Uniform { runtime, rows } => {
        Either::Left(rows.iter().map(|(id, value)| {
          let bits = runtime
            .as_ref()
            .expect("a nonempty artifact has a common runtime");
          (id, CodeGenerationModuleResults(Either::Left((bits, value))))
        }))
      }
      CodeGenerationResultStorage::Mixed(rows) => Either::Right(
        rows
          .iter()
          .map(|(id, row)| (id, CodeGenerationModuleResults(Either::Right(row)))),
      ),
    }
  }

  pub fn module_results(&self, id: &ModuleIdentifier) -> Option<CodeGenerationModuleResults<'_>> {
    Some(CodeGenerationModuleResults(match &self.storage {
      CodeGenerationResultStorage::Uniform { runtime, rows } => {
        Either::Left((runtime.as_ref()?, rows.get(id)?))
      }
      CodeGenerationResultStorage::Mixed(rows) => Either::Right(rows.get(id)?),
    }))
  }

  /// The runtime names the stored runtimes belong to.
  pub fn runtime_names(&self) -> &RuntimeNames {
    &self.runtime_names
  }
}

#[derive(Debug)]
pub struct CodeGenerationJob<'a> {
  pub module: ModuleIdentifier,
  pub hash: &'a RspackHashDigest,
  pub runtime: &'a RuntimeSpec,
  /// Other chunk runtimes that share this module hash and generated result.
  pub additional_runtimes: Vec<&'a RuntimeSpec>,
  // Most jobs have no scope. Keep it out of the queue's inline storage.
  pub scope: Option<Box<ConcatenationScope>>,
}
