use std::{borrow::Cow, collections::hash_map::Entry, fmt::Debug, hash::BuildHasher, sync::Arc};

use either::Either;
use hashbrown::HashTable;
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
use rustc_hash::{FxBuildHasher, FxHashMap as HashMap};

use crate::{
  ArchivedCodeGenerationDataConcatenationScopeOutput, ArtifactExt, AssetInfo, BindingCell,
  ChunkInitFragments, CodeGenerationDataConcatenationScopeOutput, ConcatenationScope,
  ModuleIdentifier, OutputOptions, RuntimeGlobals, RuntimeNames, RuntimeSpec, SourceType,
  TinyBitSet, incremental::IncrementalPasses,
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
  rows: IdentifierMap<ModuleResults>,
  runtimes: RuntimePool,
  runtime_names: Arc<RuntimeNames>,
}

type CodegenCell = BindingCell<CodeGenerationResult>;
type SharedRuntime = Arc<InternedRuntime>;
type RuntimeResult = (SharedRuntime, CodegenCell);

// Pooled bitmaps have a stable address, even when the pool shrinks.
// Only the pool and module rows own these handles. Views borrow the bitmap.
#[derive(Debug)]
struct InternedRuntime {
  bits: TinyBitSet,
  hash: u64,
}

#[derive(Debug, Default)]
struct RuntimePool {
  index: HashTable<SharedRuntime>,
  // The first single-runtime key stays shared until its last row is removed.
  common: Option<SharedRuntime>,
}

impl RuntimePool {
  #[inline]
  fn single(&mut self, bits: Cow<'_, TinyBitSet>, cell: CodegenCell) -> ModuleResults {
    let key = match &self.common {
      Some(key) if key.bits.same_storage(&bits) => key.clone(),
      // Even heap bitmaps are cheap to clone. Only intern these on promotion.
      Some(_) => return ModuleResults::Inline(bits.into_owned(), cell),
      None => {
        let key = self.intern(bits);
        self.common = Some(key.clone());
        key
      }
    };
    ModuleResults::Shared((key, cell))
  }

  #[inline]
  fn intern(&mut self, bits: Cow<'_, TinyBitSet>) -> SharedRuntime {
    let hash = FxBuildHasher.hash_one(bits.as_ref());
    self
      .index
      .entry(hash, |key| key.bits == *bits, |key| key.hash)
      .or_insert_with(|| {
        Arc::new(InternedRuntime {
          bits: bits.into_owned(),
          hash,
        })
      })
      .get()
      .clone()
  }
}

// Rows only append or overwrite entries, and retire as a whole. A half-full
// array of one-based positions needs neither tombstones nor a separate key.
#[derive(Debug)]
struct RowIndex {
  positions: Box<[u32]>,
}

impl RowIndex {
  fn new(entries: &[RuntimeResult], capacity: usize) -> Self {
    let mut index = Self {
      positions: vec![0; 2 * capacity.next_power_of_two()].into_boxed_slice(),
    };
    for (i, (key, _)) in entries.iter().enumerate() {
      let bucket = index.bucket(key.hash, |_| false);
      index.positions[bucket] = (i + 1) as u32;
    }
    index
  }

  #[inline]
  fn bucket(&self, hash: u64, matches: impl Fn(usize) -> bool) -> usize {
    let mask = self.positions.len() - 1;
    // Mix again so high bits in singleton bitmaps also affect the starting bucket.
    let mut pos = FxBuildHasher.hash_one(hash) as usize & mask;
    while let Some(i) = self.positions[pos].checked_sub(1) {
      if matches(i as usize) {
        break;
      }
      pos = (pos + 1) & mask;
    }
    pos
  }

  fn position_or_insert(&mut self, entries: &[RuntimeResult], key: &SharedRuntime) -> usize {
    let mut bucket = self.bucket(key.hash, |i| Arc::ptr_eq(&entries[i].0, key));
    if let Some(i) = self.positions[bucket].checked_sub(1) {
      return i as usize;
    }
    if entries.len() == self.positions.len() / 2 {
      *self = Self::new(entries, entries.len() + 1);
      bucket = self.bucket(key.hash, |_| false);
    }
    self.positions[bucket] =
      u32::try_from(entries.len() + 1).expect("too many runtimes for one module");
    entries.len()
  }

  #[inline]
  fn find(&self, hash: u64, matches: impl Fn(usize) -> bool) -> Option<usize> {
    self.positions[self.bucket(hash, matches)]
      .checked_sub(1)
      .map(|i| i as usize)
  }
}

// Store a single result inline. Larger rows keep the cells in insertion order
// and only add a lookup index once a linear search becomes expensive.
#[derive(Debug)]
enum ModuleResults {
  Shared(RuntimeResult),
  Inline(TinyBitSet, CodegenCell),
  Multiple {
    entries: Vec<RuntimeResult>,
    index: Option<RowIndex>,
    unique: bool,
  },
}

impl ModuleResults {
  const LINEAR_LIMIT: usize = 8;

  // New rows start below the indexing threshold, including during promotion.
  fn multiple(entries: Vec<RuntimeResult>, unique: bool) -> Self {
    Self::Multiple {
      entries,
      index: None,
      unique,
    }
  }

  fn set(&mut self, pool: &mut RuntimePool, bits: Cow<'_, TinyBitSet>, cell: CodegenCell) {
    match self {
      Self::Inline(k, value) if *k == *bits => *value = cell,
      Self::Shared((k, value)) if k.bits == *bits => *value = cell,
      Self::Inline(..) | Self::Shared(_) => {
        let old = std::mem::replace(self, Self::multiple(Vec::new(), true));
        let first = match old {
          Self::Shared(entry) => entry,
          Self::Inline(k, value) => (pool.intern(Cow::Owned(k)), value),
          Self::Multiple { .. } => unreachable!("matched a single result"),
        };
        let unique = first.1.has_same_value(&cell);
        *self = Self::multiple(vec![first, (pool.intern(bits), cell)], unique);
      }
      Self::Multiple {
        entries,
        index,
        unique,
      } => {
        let key = pool.intern(bits);
        let position = match index {
          Some(index) => index.position_or_insert(entries, &key),
          None => entries
            .iter()
            .position(|(k, _)| Arc::ptr_eq(k, &key))
            .unwrap_or(entries.len()),
        };
        if let Some((_, value)) = entries.get_mut(position) {
          *value = cell;
          *unique = entries[1..]
            .iter()
            .all(|(_, v)| entries[0].1.has_same_value(v));
          return;
        }
        *unique = *unique && entries[0].1.has_same_value(&cell);
        entries.push((key, cell));
        if entries.len() == Self::LINEAR_LIMIT + 1 {
          *index = Some(RowIndex::new(entries, entries.capacity()));
        }
      }
    }
  }

  #[inline]
  fn first(&self) -> &CodegenCell {
    match self {
      Self::Inline(_, cell) | Self::Shared((_, cell)) => cell,
      Self::Multiple { entries, .. } => &entries[0].1,
    }
  }

  #[inline]
  fn pooled_entries(&self) -> &[RuntimeResult] {
    match self {
      Self::Inline(..) => &[],
      Self::Shared(entry) => std::slice::from_ref(entry),
      Self::Multiple { entries, .. } => entries,
    }
  }

  #[inline]
  fn lookup(
    &self,
    bits: &TinyBitSet,
    hash: impl FnOnce() -> u64,
    matches: impl Fn(&SharedRuntime) -> bool,
  ) -> Option<&CodegenCell> {
    match self {
      Self::Shared((k, value)) => matches(k).then_some(value),
      Self::Inline(k, value) => (k == bits).then_some(value),
      Self::Multiple {
        entries,
        index: Some(index),
        ..
      } => index
        .find(hash(), |i| matches(&entries[i].0))
        .map(|i| &entries[i].1),
      Self::Multiple { entries, .. } => entries.iter().find(|(k, _)| matches(k)).map(|(_, v)| v),
    }
  }
}

/// A borrowed view of one module's code generation results.
pub struct CodeGenerationModuleResults<'a>(&'a ModuleResults);

impl<'a> CodeGenerationModuleResults<'a> {
  pub fn iter(&self) -> impl Iterator<Item = (&'a TinyBitSet, &'a CodegenCell)> + use<'a> {
    match self.0 {
      ModuleResults::Inline(bits, cell) => Either::Left(std::iter::once((bits, cell))),
      row => Either::Right(
        row
          .pooled_entries()
          .iter()
          .map(|(key, value)| (&key.bits, value)),
      ),
    }
  }

  /// Values in insertion order, independent of the runtime lookup index.
  pub fn values(&self) -> impl Iterator<Item = &'a CodegenCell> + use<'a> {
    self.iter().map(|(_, value)| value)
  }
}

impl ArtifactExt for CodeGenerationResults {
  const PASS: IncrementalPasses = IncrementalPasses::MODULES_CODEGEN;
}

impl CodeGenerationResults {
  pub fn new(runtime_names: Arc<RuntimeNames>) -> Self {
    Self {
      rows: Default::default(),
      runtimes: Default::default(),
      runtime_names,
    }
  }

  pub(crate) fn reserve(&mut self, additional: usize) {
    self.rows.reserve(additional);
  }

  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  pub fn insert(
    &mut self,
    module_identifier: ModuleIdentifier,
    codegen_res: CodeGenerationResult,
    runtimes: impl IntoIterator<Item = TinyBitSet>,
  ) {
    self.insert_results(
      module_identifier,
      codegen_res,
      runtimes.into_iter().map(Cow::Owned),
    );
  }

  #[inline]
  pub(crate) fn insert_results<'a>(
    &mut self,
    module_identifier: ModuleIdentifier,
    codegen_res: CodeGenerationResult,
    mut runtimes: impl Iterator<Item = Cow<'a, TinyBitSet>>,
  ) {
    let Some(mut current) = runtimes.next() else {
      return;
    };
    let pool = &mut self.runtimes;
    let row = match self.rows.entry(module_identifier) {
      Entry::Occupied(record) => record.into_mut(),
      Entry::Vacant(record) => {
        let Some(second) = runtimes.next() else {
          record.insert(pool.single(current, codegen_res.into()));
          return;
        };
        let mut entries = Vec::with_capacity(runtimes.size_hint().0 + 2);
        entries.push((pool.intern(current), codegen_res.clone().into()));
        current = second;
        record.insert(ModuleResults::multiple(entries, true))
      }
    };
    // Keep one runtime pending so the last cell can take ownership of the result.
    for next in runtimes {
      row.set(pool, current, codegen_res.clone().into());
      current = next;
    }
    row.set(pool, current, codegen_res.into());
  }

  pub fn remove(&mut self, module_identifier: &ModuleIdentifier) -> Option<()> {
    let removed = self.remove_modules([*module_identifier]);
    self.shrink_runtimes();
    removed.then_some(())
  }

  #[inline]
  pub(crate) fn remove_modules(
    &mut self,
    modules: impl IntoIterator<Item = ModuleIdentifier>,
  ) -> bool {
    let pool = &mut self.runtimes;
    let previous_len = self.rows.len();
    // Don't let the single-runtime cache keep the last user alive. Restore
    // it if the key is still shared after this batch.
    let cached = pool.common.take().map(|key| Arc::downgrade(&key));
    // A large batch can drop its rows and sweep the pool once. If the lower
    // bound is inconclusive, count the entries as we remove the rows.
    let modules = modules.into_iter();
    let mut checks_left = pool.index.len();
    // A vacant std entry can reserve space in a full map, even on a miss.
    if modules.size_hint().0 >= checks_left && previous_len < self.rows.capacity() {
      for id in modules {
        if let Entry::Occupied(row) = self.rows.entry(id) {
          row.remove();
        }
      }
      checks_left = 0;
    } else {
      for id in modules {
        let Some(row) = self.rows.remove(&id) else {
          continue;
        };
        let entries = row.pooled_entries();
        checks_left = checks_left.saturating_sub(entries.len());
        if checks_left == 0 {
          continue;
        }
        for (key, _) in entries {
          // The retiring row and the pool itself hold the last two handles.
          if Arc::strong_count(key) == 2 {
            pool
              .index
              .find_entry(key.hash, |k| Arc::ptr_eq(k, key))
              .expect("live runtime")
              .remove();
          }
        }
      }
    }
    if self.rows.is_empty() {
      pool.index.clear();
    } else if checks_left == 0 && self.rows.len() != previous_len {
      pool.index.retain(|k| Arc::strong_count(k) > 1);
    }
    pool.common = cached.and_then(|key| key.upgrade());
    self.rows.len() != previous_len
  }

  pub(crate) fn shrink_runtimes(&mut self) {
    let index = &mut self.runtimes.index;
    if index.capacity() >= 64 && index.len() <= index.capacity() / 4 {
      index.shrink_to_fit(|key| key.hash);
    }
  }

  #[inline]
  pub fn get(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> &CodegenCell {
    self
      .try_get(module_identifier, runtime)
      .unwrap_or_else(|error| panic!("{error}"))
  }

  #[inline]
  pub fn try_get(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> rspack_error::Result<&CodegenCell> {
    let row = self
      .rows
      .get(module_identifier)
      .ok_or_else(|| self.missing_module(module_identifier))?;
    if let Some(runtime) = runtime {
      let bits = runtime.bits();
      let result = row.lookup(bits, || FxBuildHasher.hash_one(bits), |k| k.bits == *bits);
      return result.ok_or_else(|| self.missing_runtime(module_identifier, runtime));
    }
    match row {
      ModuleResults::Inline(_, cell) | ModuleResults::Shared((_, cell)) => Ok(cell),
      ModuleResults::Multiple {
        entries,
        unique: true,
        ..
      } => Ok(&entries[0].1),
      _ => Err(rspack_error::error!(
        "No unique code generation entry for unspecified runtime for {module_identifier} "
      )),
    }
  }

  /// Return the first stored result. Only use this if all runtimes are equivalent.
  #[inline]
  pub fn get_one(&self, module_identifier: &ModuleIdentifier) -> &CodegenCell {
    self
      .rows
      .get(module_identifier)
      .unwrap_or_else(|| panic!("No code generation result for {module_identifier}"))
      .first()
  }

  pub fn get_runtime_requirements(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> RuntimeGlobals {
    *self.get(module_identifier, runtime).runtime_requirements()
  }

  #[inline]
  pub fn get_hash(
    &self,
    module_identifier: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
  ) -> Option<&RspackHashDigest> {
    self.get(module_identifier, runtime).hash()
  }

  /// Resolve the runtime once for the whole chunk, preserving module order.
  pub fn for_each_hash<'a>(
    &'a self,
    runtime: &RuntimeSpec,
    modules: impl IntoIterator<Item = ModuleIdentifier>,
    mut visit: impl FnMut(ModuleIdentifier, Option<&'a RspackHashDigest>),
  ) {
    let bits = runtime.bits();
    let hash = FxBuildHasher.hash_one(bits);
    let key = self.runtimes.index.find(hash, |k| k.bits == *bits);
    let matches = |k: &SharedRuntime| key.is_some_and(|key| Arc::ptr_eq(k, key));
    for module in modules {
      let result = self
        .rows
        .get(&module)
        .and_then(|row| row.lookup(bits, || hash, matches))
        .unwrap_or_else(|| panic!("{}", self.missing_runtime(&module, runtime)));
      visit(module, result.hash());
    }
  }

  #[cold]
  fn missing_runtime(
    &self,
    module: &ModuleIdentifier,
    runtime: &RuntimeSpec,
  ) -> rspack_error::Error {
    let Some(entry) = self.module_results(module) else {
      return self.missing_module(module);
    };
    let requested = self.runtime_names.sorted_names(runtime.bits());
    let mut available = entry
      .iter()
      .map(|(bits, _)| self.runtime_names.sorted_names(bits))
      .collect::<Vec<_>>();
    available.sort_introsort();
    rspack_error::error!(
      "No code generation result for {module} with runtime {requested:?}. Available runtimes: {available:?}"
    )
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
    self
      .rows
      .iter()
      .map(|(id, row)| (id, CodeGenerationModuleResults(row)))
  }

  pub fn module_results(&self, id: &ModuleIdentifier) -> Option<CodeGenerationModuleResults<'_>> {
    self.rows.get(id).map(CodeGenerationModuleResults)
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
