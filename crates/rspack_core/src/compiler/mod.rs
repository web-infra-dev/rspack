mod rebuild;
use std::sync::{Arc, atomic::AtomicU32};

use arc_swap::ArcSwapOption;
use futures::future::join_all;
use rspack_cacheable::cacheable;
use rspack_error::{Error, Result};
use rspack_fs::{IntermediateFileSystem, ReadableFileSystem, WritableFileSystem};
use rspack_hook::define_hook;
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_sources::BoxSource;
use rspack_tasks::{CompilerContext, within_compiler_context};
use rspack_util::{node_path::NodePath, tracing_preset::TRACING_BENCH_TARGET};
use rustc_hash::FxHashMap as HashMap;
use tokio::sync::Semaphore;
use tracing::instrument;

pub use self::rebuild::CompilationRecords;
use crate::{
  BoxPlugin, CacheOptions, CleanOptions, Compilation, CompilationAsset, CompilationLogging,
  CompilerOptions, CompilerPlatform, ContextModuleFactory, Filename, InfrastructureLogSink,
  KeepPattern, NormalModuleFactory, PluginDriver, ResolverFactory, SharedPluginDriver,
  artifacts::IncrementalArtifacts,
  compilation::build_module_graph::ModuleExecutor,
  fast_set,
  incremental::{Incremental, IncrementalPasses},
  legacy_cache::{Cache as LegacyCache, create_cache as create_legacy_cache},
  logger::Logger,
  new_cache::{Cache, CacheFacade, CacheValue, CompilerCache, LoaderCache, create_loader_cache},
  trim_dir,
};

#[cacheable]
#[derive(Debug)]
struct Meta {
  pub max_dependency_id: u32,
}

// should be SyncHook, but rspack need call js hook
define_hook!(CompilerThisCompilation: Series(compilation: &mut Compilation, params: &mut CompilationParams), intercept = true);
// should be SyncHook, but rspack need call js hook
define_hook!(CompilerCompilation: Series(compilation: &mut Compilation, params: &mut CompilationParams), intercept = true);
// should be AsyncParallelHook
define_hook!(CompilerMake: Series(compilation: &mut Compilation), intercept = true);
define_hook!(CompilerFinishMake: Series(compilation: &mut Compilation), intercept = true);
define_hook!(CompilerAfterCompile: Series(compilation: &mut Compilation), intercept = true);
// should be SyncBailHook, but rspack need call js hook
define_hook!(CompilerShouldEmit: SeriesBail(compilation: &mut Compilation) -> bool, intercept = true);
define_hook!(CompilerShouldRecord: SeriesBail(compilation: &mut Compilation) -> bool);
define_hook!(CompilerEmit: Series(compilation: &mut Compilation), intercept = true);
define_hook!(CompilerAfterEmit: Series(compilation: &mut Compilation), intercept = true);
define_hook!(CompilerAssetEmitted: Series(compilation: &Compilation, filename: &str, info: &AssetEmittedInfo), intercept = true);
define_hook!(CompilerClose: Series(compilation: &Compilation));
define_hook!(CompilerDone: Series(compilation: &Compilation));
define_hook!(CompilerFailed: Series(compilation: &Compilation, error: &Error));

#[derive(Debug, Default)]
pub struct CompilerHooks {
  pub this_compilation: CompilerThisCompilationHook,
  pub compilation: CompilerCompilationHook,
  pub make: CompilerMakeHook,
  pub finish_make: CompilerFinishMakeHook,
  pub after_compile: CompilerAfterCompileHook,
  pub should_emit: CompilerShouldEmitHook,
  pub should_record: CompilerShouldRecordHook,
  pub emit: CompilerEmitHook,
  pub after_emit: CompilerAfterEmitHook,
  pub asset_emitted: CompilerAssetEmittedHook,
  pub close: CompilerCloseHook,
  pub done: CompilerDoneHook,
  pub failed: CompilerFailedHook,
}

static COMPILER_ID: AtomicU32 = AtomicU32::new(0);

#[cacheable]
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub struct CompilerId(u32);

impl CompilerId {
  pub fn new() -> Self {
    Self(COMPILER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
  }
}

impl Default for CompilerId {
  fn default() -> Self {
    Self::new()
  }
}
impl CompilerId {
  pub fn as_u32(&self) -> u32 {
    self.0
  }

  pub fn from_u32(id: u32) -> Self {
    Self(id)
  }
}

// bounds open file descriptors during emit, same limit as webpack's Compiler.emitAssets
const EMIT_ASSETS_CONCURRENCY_LIMIT: usize = 15;

/// Optional output backend that can retain sources without eagerly producing bytes.
/// A batch must be visible through the compiler's ordinary output filesystem before
/// returning. Return None to delegate the entire batch to the ordinary filesystem.
/// Results correspond to the input order and report actual writes.
#[async_trait::async_trait]
pub trait AssetWriter: std::fmt::Debug + Send + Sync {
  async fn write_assets(&self, assets: Vec<OutputAsset>) -> Result<Option<Vec<bool>>>;
}

#[derive(Debug)]
pub struct OutputAsset {
  pub path: Utf8PathBuf,
  pub source: BoxSource,
  pub compare: bool,
  pub immutable: bool,
}

#[derive(Debug)]
pub struct Compiler {
  id: CompilerId,
  pub compiler_path: Arc<str>,
  pub options: Arc<CompilerOptions>,
  pub output_filesystem: Arc<dyn WritableFileSystem>,
  pub asset_writer: Option<Box<dyn AssetWriter>>,
  pub intermediate_filesystem: Arc<dyn IntermediateFileSystem>,
  pub input_filesystem: Arc<dyn ReadableFileSystem>,
  pub compilation: Compilation,
  pub plugin_driver: SharedPluginDriver,
  pub buildtime_plugin_driver: SharedPluginDriver,
  pub resolver_factory: Arc<ResolverFactory>,
  pub loader_resolver_factory: Arc<ResolverFactory>,
  pub cache: Box<dyn LegacyCache>,
  incremental_artifacts: IncrementalArtifacts,
  new_cache: CompilerCache,
  loader_cache: ArcSwapOption<LoaderCache>,
  /// emitted asset versions
  /// the key of HashMap is filename, the value of HashMap is version
  pub emitted_asset_versions: HashMap<String, String>,
  pub platform: Arc<CompilerPlatform>,
  compiler_context: Arc<CompilerContext>,
  last_records: Option<Arc<CompilationRecords>>,
}

impl Compiler {
  #[allow(clippy::too_many_arguments)]
  pub fn new(
    compiler_path: Arc<str>,
    options: CompilerOptions,
    plugins: Vec<BoxPlugin>,
    buildtime_plugins: Vec<BoxPlugin>,
    input_filesystem: Arc<dyn ReadableFileSystem>,
    output_filesystem: Arc<dyn WritableFileSystem>,
    intermediate_filesystem: Arc<dyn IntermediateFileSystem>,
    resolver_factory: Arc<ResolverFactory>,
    loader_resolver_factory: Arc<ResolverFactory>,
    compiler_context: Option<Arc<CompilerContext>>,
    platform: Arc<CompilerPlatform>,
    cache: Arc<Cache>,
    _infrastructure_log_sink: Arc<dyn InfrastructureLogSink>,
  ) -> Self {
    #[cfg(debug_assertions)]
    {
      if let Ok(mut debug_info) = crate::debug_info::DEBUG_INFO.lock() {
        debug_info.with_context(options.context.to_string());
      }
    }

    let options = Arc::new(options);
    let compilation_logging: CompilationLogging = Default::default();
    let plugin_driver = PluginDriver::new(options.clone(), plugins, resolver_factory.clone());
    let buildtime_plugin_driver =
      PluginDriver::new(options.clone(), buildtime_plugins, resolver_factory.clone());
    let new_cache = CompilerCache::new(cache, compiler_path.clone());
    let loader_cache = create_loader_cache(&options, &new_cache);
    let cache = create_legacy_cache(
      &compiler_path,
      options.clone(),
      input_filesystem.clone(),
      intermediate_filesystem.clone(),
      compilation_logging.clone(),
    );
    let incremental = Incremental::new_cold(options.incremental);
    let module_executor = ModuleExecutor::default();

    let id = CompilerId::new();
    let compiler_context = compiler_context.unwrap_or_else(|| Arc::new(CompilerContext::new()));
    Self {
      id,
      options: options.clone(),
      compilation: Compilation::new(
        id,
        options,
        platform.clone(),
        plugin_driver.clone(),
        buildtime_plugin_driver.clone(),
        resolver_factory.clone(),
        loader_resolver_factory.clone(),
        None,
        incremental,
        Some(module_executor),
        compilation_logging,
        new_cache.clone(),
        loader_cache.as_ref().map_or_default(Arc::downgrade),
        Default::default(),
        Default::default(),
        input_filesystem.clone(),
        intermediate_filesystem.clone(),
        output_filesystem.clone(),
        false,
        compiler_context.clone(),
      ),
      compiler_path,
      asset_writer: None,
      output_filesystem,
      intermediate_filesystem,
      plugin_driver,
      buildtime_plugin_driver,
      resolver_factory,
      loader_resolver_factory,
      cache,
      incremental_artifacts: IncrementalArtifacts::default(),
      new_cache,
      loader_cache: ArcSwapOption::new(loader_cache),
      emitted_asset_versions: Default::default(),
      input_filesystem,
      platform,
      compiler_context,
      last_records: None,
    }
  }

  pub fn id(&self) -> CompilerId {
    self.id
  }

  pub fn get_cache(&self, name: &str) -> CacheFacade {
    self.new_cache.facade(name)
  }

  fn store_cache_metadata(&mut self, build_succeeded: bool) {
    if self.new_cache.has_file_cache() {
      // A fatal error can leave the module graph artifact unavailable.
      if build_succeeded {
        if let CacheOptions::Persistent(options) = &self.options.cache {
          self.compilation.build_dependencies.extend(
            options
              .build_dependencies
              .iter()
              .map(|path| InternedPath::from(path.as_path())),
          );
        }
        let (build_dependencies, _, _, _) = self.compilation.build_dependencies();
        self
          .new_cache
          .store_build_dependencies(build_dependencies.cloned().collect());
      }

      self.get_cache("meta").store(
        "state",
        None,
        CacheValue::new(Meta {
          max_dependency_id: self.compiler_context.dependency_id(),
        }),
      );
    };
  }

  pub async fn run(&mut self) -> Result<()> {
    self.build().await?;
    Ok(())
  }

  pub async fn build(&mut self) -> Result<()> {
    let compiler_context = self.compiler_context.clone();
    let result = match within_compiler_context(compiler_context, self.build_inner()).await {
      Ok(_) => {
        self
          .plugin_driver
          .compiler_hooks
          .done
          .call(&self.compilation)
          .await
      }
      Err(e) => {
        let failed = self
          .plugin_driver
          .compiler_hooks
          .failed
          .call(&self.compilation, &e)
          .await;
        failed.and(Err(e))
      }
    };
    self.store_cache_metadata(result.is_ok());
    result
  }

  #[instrument("Compiler:build",target=TRACING_BENCH_TARGET, skip_all)]
  async fn build_inner(&mut self) -> Result<()> {
    if self.new_cache.has_file_cache() {
      let meta_cache = self.get_cache("meta");
      if let Some(restored) = meta_cache.get::<Meta>("state", None) {
        let current = self.compiler_context.dependency_id();
        if current == 0 {
          self
            .compiler_context
            .set_dependency_id(restored.max_dependency_id);
          meta_cache.record_reuse();
        }
      }
    }
    // TODO: clear the outdated cache entries in resolver,
    // TODO: maybe it's better to use external entries.
    let plugin_driver_clone = self.plugin_driver.clone();
    let resolver_factory_clone = self.resolver_factory.clone();
    let loader_resolver_factory_clone = self.loader_resolver_factory.clone();
    let compilation_id = self.compilation.id();
    let _guard = scopeguard::guard((), move |_| {
      resolver_factory_clone.clear_cache();
      loader_resolver_factory_clone.clear_cache();
      plugin_driver_clone.clear_cache(compilation_id)
    });
    let compilation_logging = self.compilation.get_logging().clone();
    compilation_logging.clear();
    self.incremental_artifacts.reset();

    fast_set(
      &mut self.compilation,
      Compilation::new(
        self.id,
        self.options.clone(),
        self.platform.clone(),
        self.plugin_driver.clone(),
        self.buildtime_plugin_driver.clone(),
        self.resolver_factory.clone(),
        self.loader_resolver_factory.clone(),
        None,
        Incremental::new_cold(self.options.incremental),
        Some(Default::default()),
        compilation_logging,
        self.new_cache.clone(),
        self
          .loader_cache
          .load()
          .as_ref()
          .map_or_default(Arc::downgrade),
        Default::default(),
        Default::default(),
        self.input_filesystem.clone(),
        self.intermediate_filesystem.clone(),
        self.output_filesystem.clone(),
        false,
        self.compiler_context.clone(),
      ),
    );
    self.compile().await?;
    self
      .plugin_driver
      .compiler_hooks
      .after_compile
      .call(&mut self.compilation)
      .await?;
    self.compile_done().await?;
    self.cache.after_compile(&self.compilation).await;
    #[cfg(allocative)]
    crate::utils::snapshot_allocative("build", self)?;

    Ok(())
  }
  #[instrument("Compiler:compile", target=TRACING_BENCH_TARGET,skip_all)]
  async fn compile(&mut self) -> Result<()> {
    let resolver_cache = self.compilation.resolver_cache.as_ref();
    self
      .resolver_factory
      .set_resolver_cache(resolver_cache.map(|cache| cache.child("normal")));
    self
      .loader_resolver_factory
      .set_resolver_cache(resolver_cache.map(|cache| cache.child("loader")));
    let mut compilation_params = self.new_compilation_params();
    // Make sure `thisCompilation` is emitted before any JS side access to `JsCompilation`.
    self
      .plugin_driver
      .compiler_hooks
      .this_compilation
      .call(&mut self.compilation, &mut compilation_params)
      .await?;
    // The binding registers the JS `thisCompilation` taps with `cache = false,
    // skip = false`, so this call always waits for the JS thread to answer. No
    // JS read of the previous assets that started before the swap is still in
    // progress, so they can be freed now.
    self.incremental_artifacts.free_previous_assets();
    self
      .plugin_driver
      .compiler_hooks
      .compilation
      .call(&mut self.compilation, &mut compilation_params)
      .await?;

    // Validate snapshots after the compilation hooks can write virtual files.
    self.cache.before_compile(&mut self.compilation).await;

    let logger = self.compilation.get_logger("rspack.Compiler");
    let start = logger.time("seal compilation");
    self
      .compilation
      .run_passes_with_incremental_artifacts(
        self.plugin_driver.clone(),
        &mut self.incremental_artifacts,
        &mut *self.cache,
      )
      .await?;
    logger.time_end(start);

    // Consume plugin driver diagnostic
    let plugin_driver_diagnostics = self.plugin_driver.take_diagnostic();
    self
      .compilation
      .extend_diagnostics(plugin_driver_diagnostics);

    Ok(())
  }

  #[instrument("Compile:done", skip_all)]
  async fn compile_done(&mut self) -> Result<()> {
    let logger = self.compilation.get_logger("rspack.Compiler");

    let should_record = !matches!(
      self
        .plugin_driver
        .compiler_hooks
        .should_record
        .call(&mut self.compilation)
        .await?,
      Some(false)
    );

    if should_record {
      self.last_records = Some(Arc::new(CompilationRecords::record(&self.compilation)));
    }

    if matches!(
      self
        .plugin_driver
        .compiler_hooks
        .should_emit
        .call(&mut self.compilation)
        .await?,
      Some(false)
    ) {
      return Ok(());
    }

    let start = logger.time("emitAssets");
    self.emit_assets().await?;
    logger.time_end(start);

    Ok(())
  }

  #[instrument("emit_assets", skip_all)]
  pub async fn emit_assets(&mut self) -> Result<()> {
    let output_path_str = self
      .compilation
      .get_path(
        &Filename::from(&self.options.output.path),
        Default::default(),
      )
      .await?;
    let output_path = Utf8Path::new(&output_path_str);
    self.run_clean_options(output_path).await?;

    self
      .plugin_driver
      .compiler_hooks
      .emit
      .call(&mut self.compilation)
      .await?;

    self.output_filesystem.create_dir_all(output_path).await?;

    let mut new_emitted_asset_versions = HashMap::default();
    let emit_assets_incremental = self
      .compilation
      .incremental
      .passes_enabled(IncrementalPasses::EMIT_ASSETS);

    // This iterator is only traversed twice for a batch-capable backend. Keep
    // the common disk path allocation-free and preserve its incremental skip.
    let pending = self.compilation.assets().iter().map(|(filename, asset)| {
      let same_version = emit_assets_incremental
        && !asset.info.version.is_empty()
        && self.emitted_asset_versions.get(filename) == Some(&asset.info.version);
      (filename, asset, same_version)
    });

    // Keep the original bounded write path for disk and user-supplied filesystems.
    // A memory volume can publish the whole batch in one main-thread callback.
    let writes = if let Some(writer) = &self.asset_writer
      && !self.compilation.assets().is_empty()
    {
      let assets: Vec<_> = pending
        .clone()
        .filter_map(|(name, asset, same_version)| {
          let source = asset.get_source()?;
          let (target, immutable) = Self::asset_target(name, asset);
          Some(OutputAsset {
            path: output_path.node_join(target),
            source: source.clone(),
            // A plugin may have replaced a source after the filename hash was computed.
            compare: self.options.output.compare_before_emit || same_version,
            immutable: self.options.output.compare_before_emit && immutable,
          })
        })
        .collect();
      let count = assets.len();
      let written = writer.write_assets(assets).await?;
      if written.as_ref().is_some_and(|items| items.len() != count) {
        return Err(rspack_error::error!(
          "Unexpected number of asset write results"
        ));
      }
      written
    } else {
      None
    };

    let emit_limit = Arc::new(Semaphore::new(EMIT_ASSETS_CONCURRENCY_LIMIT));
    let emit_results = rspack_parallel::scope(|token| {
      let mut results = writes.into_iter().flatten();
      for (filename, asset, same_version) in pending {
        if emit_assets_incremental {
          new_emitted_asset_versions.insert(filename.clone(), asset.info.version.clone());
        }
        let Some(source) = asset.get_source() else {
          continue;
        };
        let written = results.next();
        if same_version && !written.unwrap_or_default() {
          continue;
        }
        // SAFETY: await immediately and trust caller to poll future entirely
        let s = unsafe { token.used((&self, filename, asset, source, output_path)) };
        let emit_limit = emit_limit.clone();
        s.spawn(
          move |(this, filename, asset, source, output_path)| async move {
            let _permit = emit_limit
              .acquire()
              .await
              .expect("emit limit semaphore should not be closed");
            this
              .emit_asset(output_path, filename, asset, source, written)
              .await
          },
        );
      }
    })
    .await;

    for result in emit_results {
      result.map_err(|error| rspack_error::error!("Emit asset failed: {error}"))??;
    }

    self.emitted_asset_versions = new_emitted_asset_versions;

    self
      .plugin_driver
      .compiler_hooks
      .after_emit
      .call(&mut self.compilation)
      .await
  }

  fn asset_target<'a>(filename: &'a str, asset: &CompilationAsset) -> (&'a str, bool) {
    let (target, query) = filename.split_once('?').unwrap_or((filename, ""));
    let immutable = asset.info.immutable.unwrap_or(false)
      && (query.is_empty()
        || asset
          .info
          .content_hash
          .iter()
          .chain(&asset.info.chunk_hash)
          .chain(&asset.info.full_hash)
          .any(|hash| target.contains(hash)));
    (target, immutable)
  }

  async fn emit_asset(
    &self,
    output_path: &Utf8Path,
    filename: &str,
    asset: &CompilationAsset,
    source: &BoxSource,
    written: Option<bool>,
  ) -> Result<()> {
    let (target, immutable) = Self::asset_target(filename, asset);
    let file_path = output_path.node_join(target);
    let emitted = if let Some(written) = written {
      written
    } else {
      if target.contains(['/', '\\']) {
        let parent = file_path.parent().unwrap_or(&file_path);
        self.output_filesystem.create_dir_all(parent).await?;
      }
      let existing = if self.options.output.compare_before_emit {
        self
          .output_filesystem
          .stat(&file_path)
          .await
          .ok()
          .filter(|stat| stat.is_file)
      } else {
        None
      };
      if immutable && existing.is_some() {
        false
      } else {
        let content = source.buffer();
        if existing.is_some_and(|stat| stat.size == content.len() as u64)
          && let Ok(previous) = self.output_filesystem.read_file(&file_path).await
          && content == previous
        {
          false
        } else {
          self
            .output_filesystem
            .write_buffer(&file_path, content)
            .await?;
          true
        }
      }
    };
    if emitted {
      self.compilation.emitted_assets.insert(filename.to_string());
    }
    let info = AssetEmittedInfo {
      output_path: output_path.to_owned(),
      source: source.clone(),
      target_path: file_path,
    };
    self
      .plugin_driver
      .compiler_hooks
      .asset_emitted
      .call(&self.compilation, filename, &info)
      .await
  }

  async fn run_clean_options(&mut self, output_path: &Utf8Path) -> Result<()> {
    let clean_options = &self.options.output.clean;

    // keep all
    if let CleanOptions::CleanAll(false) = clean_options {
      return Ok(());
    }

    if self.emitted_asset_versions.is_empty() {
      match clean_options {
        CleanOptions::CleanAll(true) => {
          self.output_filesystem.remove_dir_all(output_path).await?;
        }
        CleanOptions::KeepPath(p) => {
          let path = output_path.join(p);
          trim_dir(
            &*self.output_filesystem,
            output_path,
            KeepPattern::Path(&path),
          )
          .await?;
        }
        CleanOptions::KeepRegex(r) => {
          let keep_pattern = KeepPattern::Regex(r);
          trim_dir(&*self.output_filesystem, output_path, keep_pattern).await?;
        }
        CleanOptions::KeepFunc(f) => {
          let keep_pattern = KeepPattern::Func(f);
          trim_dir(&*self.output_filesystem, output_path, keep_pattern).await?;
        }
        _ => {}
      }

      return Ok(());
    }

    let assets = self.compilation.assets();
    join_all(self.emitted_asset_versions.keys().filter_map(|filename| {
      if !assets.contains_key(filename) {
        let filename = filename.to_owned();
        Some(async {
          if !clean_options.keep(&filename).await {
            let filename = output_path.join(filename);
            let _ = self.output_filesystem.remove_file(&filename).await;
          }
        })
      } else {
        None
      }
    }))
    .await;

    Ok(())
  }

  pub fn new_compilation_params(&self) -> CompilationParams {
    CompilationParams {
      normal_module_factory: Arc::new(NormalModuleFactory::new(
        self.options.clone(),
        self.loader_resolver_factory.clone(),
        self.plugin_driver.clone(),
      )),
      context_module_factory: Arc::new(ContextModuleFactory::new(
        self.resolver_factory.clone(),
        self.loader_resolver_factory.clone(),
        self.plugin_driver.clone(),
      )),
    }
  }

  pub async fn close(&self) -> Result<()> {
    let result = self
      .plugin_driver
      .compiler_hooks
      .close
      .call(&self.compilation)
      .await;

    self.cache.close().await;
    let loader_cache = self.loader_cache.swap(None);
    if let Some(loader_cache) = loader_cache {
      // The last owner's Drop flushes and joins the filesystem cache worker.
      tokio::task::spawn_blocking(move || drop(loader_cache))
        .await
        .expect("loader cache drop should complete");
    }
    result
  }
}

#[derive(Debug)]
pub struct CompilationParams {
  pub normal_module_factory: Arc<NormalModuleFactory>,
  pub context_module_factory: Arc<ContextModuleFactory>,
}

#[derive(Debug)]
pub struct AssetEmittedInfo {
  pub source: BoxSource,
  pub output_path: Utf8PathBuf,
  pub target_path: Utf8PathBuf,
}
