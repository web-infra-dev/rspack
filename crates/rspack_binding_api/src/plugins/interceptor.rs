use std::{
  ffi::c_void,
  marker::PhantomData,
  sync::{
    Arc, RwLock,
    atomic::{AtomicU64, Ordering},
  },
};

use async_trait::async_trait;
use cow_utils::CowUtils;
use napi::{
  Either, Env, JsValue,
  bindgen_prelude::{Buffer, FnArgs, FromNapiValue, Function, JsValuesTupleIntoVec, Promise},
};
use rspack_collections::{Identifier, IdentifierMap, IdentifierSet};
use rspack_core::{
  AfterResolveResult, AssetEmittedInfo, AsyncModulesArtifact, BeforeResolveResult, BindingCell,
  BoxModule, ChunkGraph, ChunkUkey, CircularModulesInfo, Compilation,
  CompilationAdditionalTreeRuntimeRequirements, CompilationAdditionalTreeRuntimeRequirementsHook,
  CompilationAfterOptimizeModules, CompilationAfterOptimizeModulesHook,
  CompilationAfterProcessAssets, CompilationAfterProcessAssetsHook, CompilationAfterSeal,
  CompilationAfterSealHook, CompilationBeforeModuleIds, CompilationBeforeModuleIdsHook,
  CompilationBuildModule, CompilationBuildModuleHook, CompilationChunkAsset,
  CompilationChunkAssetHook, CompilationChunkHash, CompilationChunkHashHook,
  CompilationExecuteModule, CompilationExecuteModuleHook, CompilationFinishModules,
  CompilationFinishModulesHook, CompilationId, CompilationOptimizeChunkModules,
  CompilationOptimizeChunkModulesHook, CompilationOptimizeChunks, CompilationOptimizeChunksHook,
  CompilationOptimizeModules, CompilationOptimizeModulesHook, CompilationOptimizeTree,
  CompilationOptimizeTreeHook, CompilationParams, CompilationProcessAssets,
  CompilationProcessAssetsHook, CompilationRuntimeModule, CompilationRuntimeModuleHook,
  CompilationRuntimeRequirementInTree, CompilationRuntimeRequirementInTreeHook, CompilationSeal,
  CompilationSealHook, CompilationStillValidModule, CompilationStillValidModuleHook,
  CompilationSucceedModule, CompilationSucceedModuleHook, CompilerAfterCompile,
  CompilerAfterCompileHook, CompilerAfterEmit, CompilerAfterEmitHook, CompilerAssetEmitted,
  CompilerAssetEmittedHook, CompilerCompilation, CompilerCompilationHook, CompilerEmit,
  CompilerEmitHook, CompilerFinishMake, CompilerFinishMakeHook, CompilerId, CompilerMake,
  CompilerMakeHook, CompilerShouldEmit, CompilerShouldEmitHook, CompilerThisCompilation,
  CompilerThisCompilationHook, ContextModuleFactoryAfterResolve,
  ContextModuleFactoryAfterResolveHook, ContextModuleFactoryBeforeResolve,
  ContextModuleFactoryBeforeResolveHook, ExecuteModuleId, ExternalModuleChunkCondition,
  ExternalModuleChunkConditionHook, Module, ModuleFactoryCreateData, ModuleId, ModuleIdentifier,
  ModuleIdsArtifact, NormalModule, NormalModuleCreateData, NormalModuleFactoryAfterResolve,
  NormalModuleFactoryAfterResolveHook, NormalModuleFactoryBeforeResolve,
  NormalModuleFactoryBeforeResolveHook, NormalModuleFactoryCreateModule,
  NormalModuleFactoryCreateModuleHook, NormalModuleFactoryFactorize,
  NormalModuleFactoryFactorizeHook, NormalModuleFactoryResolve,
  NormalModuleFactoryResolveForScheme, NormalModuleFactoryResolveForSchemeHook,
  NormalModuleFactoryResolveHook, NormalModuleFactoryResolveResult, ResourceData, RuntimeGlobals,
  RuntimeModule, RuntimeModuleGenerateContext, Scheme,
};
use rspack_error::Diagnostic;
use rspack_hash::RspackHasher;
use rspack_hook::{Hook, Interceptor};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use rspack_plugin_html::{
  AfterEmitData, AfterTemplateExecutionData, AlterAssetTagGroupsData, AlterAssetTagsData,
  BeforeAssetTagGenerationData, BeforeEmitData, HtmlPluginAfterEmit, HtmlPluginAfterEmitHook,
  HtmlPluginAfterTemplateExecution, HtmlPluginAfterTemplateExecutionHook,
  HtmlPluginAlterAssetTagGroups, HtmlPluginAlterAssetTagGroupsHook, HtmlPluginAlterAssetTags,
  HtmlPluginAlterAssetTagsHook, HtmlPluginBeforeAssetTagGeneration,
  HtmlPluginBeforeAssetTagGenerationHook, HtmlPluginBeforeEmit, HtmlPluginBeforeEmitHook,
};
use rspack_plugin_javascript::{JavascriptModulesChunkHash, JavascriptModulesChunkHashHook};
use rspack_plugin_real_content_hash::{
  RealContentHashPluginUpdateHash, RealContentHashPluginUpdateHashHook,
};
use rspack_plugin_rsdoctor::{
  RsdoctorAssetPatch, RsdoctorChunkGraph, RsdoctorModuleGraph, RsdoctorModuleIdsPatch,
  RsdoctorModuleSourcesPatch, RsdoctorPluginAssets, RsdoctorPluginAssetsHook,
  RsdoctorPluginChunkGraph, RsdoctorPluginChunkGraphHook, RsdoctorPluginModuleGraph,
  RsdoctorPluginModuleGraphHook, RsdoctorPluginModuleIds, RsdoctorPluginModuleIdsHook,
  RsdoctorPluginModuleSources, RsdoctorPluginModuleSourcesHook,
};
use rspack_plugin_runtime::{
  CreateLinkData, CreateScriptData, LinkPrefetchData, LinkPreloadData, RuntimePluginCreateLink,
  RuntimePluginCreateLinkHook, RuntimePluginCreateScript, RuntimePluginCreateScriptHook,
  RuntimePluginLinkPrefetch, RuntimePluginLinkPrefetchHook, RuntimePluginLinkPreload,
  RuntimePluginLinkPreloadHook,
};
use rspack_tasks::within_compiler_context;
use rustc_hash::FxHashMap;

use crate::{
  asset::JsAssetEmittedArgs,
  chunk::{ChunkWrapper, JsChunkAssetArgs},
  compilation::JsCompilationWrapper,
  compiler_scoped_tsfn::CompilerScopedTsFnHandle,
  context_module_factory::{
    JsContextModuleFactoryAfterResolveDataWrapper, JsContextModuleFactoryAfterResolveResult,
    JsContextModuleFactoryBeforeResolveDataWrapper, JsContextModuleFactoryBeforeResolveResult,
  },
  html::{
    JsAfterEmitData, JsAfterTemplateExecutionData, JsAlterAssetTagGroupsData, JsAlterAssetTagsData,
    JsBeforeAssetTagGenerationData, JsBeforeEmitData,
  },
  module::{JsExecuteModuleArg, JsRuntimeModule, JsRuntimeModuleArg, ModuleObject},
  normal_module_factory::{
    JsNormalModuleFactoryCreateModuleArgs, JsResolveData, JsResolveForSchemeArgs,
    JsResolveForSchemeOutput,
  },
  resource_data::JsResourceData,
  rsdoctor::{
    JsRsdoctorAssetPatch, JsRsdoctorChunkGraph, JsRsdoctorModuleGraph, JsRsdoctorModuleIdsPatch,
    JsRsdoctorModuleSourcesPatch,
  },
  runtime::{
    JsAdditionalTreeRuntimeRequirementsArg, JsAdditionalTreeRuntimeRequirementsResult,
    JsCreateLinkData, JsCreateScriptData, JsLinkPrefetchData, JsLinkPreloadData, JsRuntimeGlobals,
    JsRuntimeRequirementInTreeArg, JsRuntimeRequirementInTreeResult,
  },
  source::JsSourceToJs,
};

#[napi(object)]
pub struct JsModuleForIds {
  pub identifier: String,
}

#[napi(object)]
pub struct JsBeforeModuleIdsArg {
  pub modules: Vec<JsModuleForIds>,
}

impl JsBeforeModuleIdsArg {
  pub fn new(_compilation: &Compilation, modules: &IdentifierSet) -> Self {
    Self {
      modules: modules
        .iter()
        .map(|id| JsModuleForIds {
          identifier: id.to_string(),
        })
        .collect(),
    }
  }
}

#[napi(object)]
pub struct JsBeforeModuleIdsResult {
  #[napi(ts_type = "Record<string, string | number>")]
  pub assignments: FxHashMap<String, Either<String, u32>>,
}

#[napi(object, object_from_js = false)]
pub struct JsRealContentHashPluginUpdateHashData {
  pub assets: Vec<Buffer>,
  pub old_hash: String,
}

#[napi(object)]
pub struct JsTap<'f> {
  #[napi(ts_type = "(...args: any[]) => any")]
  pub function: Function<'f>,
  pub stage: i32,
}

#[derive(Clone)]
pub struct ThreadsafeJsTap {
  pub function: DynThreadsafeFunction,
  pub stage: i32,
}

impl ThreadsafeJsTap {
  pub fn from_js_tap(js_tap: JsTap, env: Env) -> napi::Result<Self> {
    let function =
      unsafe { DynThreadsafeFunction::from_napi_value(env.raw(), js_tap.function.raw()) }?;
    Ok(Self {
      function,
      stage: js_tap.stage,
    })
  }
}

impl FromNapiValue for ThreadsafeJsTap {
  unsafe fn from_napi_value(
    env: napi::sys::napi_env,
    napi_val: napi::sys::napi_value,
  ) -> napi::Result<Self> {
    unsafe {
      let t = JsTap::from_napi_value(env, napi_val)?;
      ThreadsafeJsTap::from_js_tap(t, Env::from_raw(env))
    }
  }
}

struct ThreadsafeJsTapFunction<T, R> {
  inner: DynThreadsafeFunction,
  _marker: PhantomData<fn(T) -> R>,
}

impl<T, R> Clone for ThreadsafeJsTapFunction<T, R> {
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
      _marker: PhantomData,
    }
  }
}

impl<T, R> ThreadsafeJsTapFunction<T, R> {
  fn new(inner: DynThreadsafeFunction) -> Self {
    Self {
      inner,
      _marker: PhantomData,
    }
  }
}

impl<T, R> ThreadsafeJsTapFunction<T, R>
where
  T: 'static + JsValuesTupleIntoVec,
  R: 'static + FromNapiValue,
{
  #[inline]
  fn call_with_sync(&self, value: T) -> impl Future<Output = rspack_error::Result<R>> {
    self.inner.call_with_sync::<T, R>(value)
  }
}

impl<T, R> ThreadsafeJsTapFunction<T, Promise<R>>
where
  T: 'static + JsValuesTupleIntoVec,
  R: 'static + FromNapiValue,
{
  #[inline]
  fn call_with_promise(&self, value: T) -> impl Future<Output = rspack_error::Result<R>> {
    self.inner.call_with_promise::<T, R>(value)
  }
}

type RegisterFunctionOutput = Vec<ThreadsafeJsTap>;
// The register callback itself is compiler-scoped because it can capture compiler or
// compilation JS objects across builds. The taps returned by that callback stay as ordinary
// TSFNs: uncached taps die with the returned vector, while cached taps are explicitly
// released by `clear_cache()`.
type RegisterFunction = CompilerScopedTsFnHandle<Vec<i32>, RegisterFunctionOutput>;

struct RegisterJsTapsInner {
  register: RegisterFunction,
  cache: RegisterJsTapsCache,
  non_skippable_registers: Option<NonSkippableRegisters>,
}

impl Clone for RegisterJsTapsInner {
  fn clone(&self) -> Self {
    Self {
      register: self.register.clone(),
      cache: self.cache.clone(),
      non_skippable_registers: self.non_skippable_registers.clone(),
    }
  }
}

enum RegisterJsTapsCache {
  NoCache,
  Cache(Arc<RwLock<Option<RegisterFunctionOutput>>>),
}

impl Clone for RegisterJsTapsCache {
  fn clone(&self) -> Self {
    match self {
      Self::NoCache => Self::NoCache,
      Self::Cache(c) => Self::Cache(c.clone()),
    }
  }
}

impl RegisterJsTapsCache {
  pub fn new(cache: bool) -> Self {
    if cache {
      Self::Cache(Default::default())
    } else {
      Self::NoCache
    }
  }
}

impl RegisterJsTapsInner {
  pub fn new(
    register: RegisterFunction,
    non_skippable_registers: Option<NonSkippableRegisters>,
    cache: bool,
  ) -> Self {
    Self {
      register,
      cache: RegisterJsTapsCache::new(cache),
      non_skippable_registers,
    }
  }

  fn is_enabled(&self, bit: u64) -> bool {
    self
      .non_skippable_registers
      .as_ref()
      .is_none_or(|registers| registers.is_non_skippable(bit))
  }

  // Pass a function pointer per batch so the poll code does not embed each
  // tap's vtable. The loop still creates typed taps without indirect calls.
  #[inline(never)]
  fn register_taps<'a, T: 'a>(
    &'a self,
    stages: &'a [i32],
    convert: fn(RegisterFunctionOutput) -> Vec<T>,
  ) -> futures::future::BoxFuture<'a, rspack_error::Result<Vec<T>>> {
    Box::pin(async move { self.call_register(stages).await.map(convert) })
  }

  pub async fn call_register(
    &self,
    used_stages: &[i32],
  ) -> rspack_error::Result<RegisterFunctionOutput> {
    if let RegisterJsTapsCache::Cache(rw) = &self.cache {
      let cache = {
        #[allow(clippy::unwrap_used)]
        rw.read().unwrap().clone()
      };
      Ok(match cache {
        Some(js_taps) => js_taps,
        None => {
          let js_taps = self.call_register_impl(used_stages).await?;
          {
            #[allow(clippy::unwrap_used)]
            let mut cache = rw.write().unwrap();
            *cache = Some(js_taps.clone());
          }
          js_taps
        }
      })
    } else {
      let js_taps = self.call_register_impl(used_stages).await?;
      Ok(js_taps)
    }
  }

  async fn call_register_impl(
    &self,
    used_stages: &[i32],
  ) -> rspack_error::Result<RegisterFunctionOutput> {
    debug_assert!(used_stages.is_sorted());
    let mut used_stages = used_stages.to_vec();
    used_stages.dedup();
    self.register.call_with_sync(used_stages).await
  }

  fn clear_cache(&self) {
    match &self.cache {
      RegisterJsTapsCache::NoCache => {}
      RegisterJsTapsCache::Cache(cache) => {
        #[allow(clippy::unwrap_used)]
        let mut cache = cache.write().unwrap();
        *cache = None;
      }
    }
  }
}

/// define js taps register
/// cache: add cache for register function, used for `before_resolve` or `build_module`
///        which run register function multiple times for every module, cache will ensure
///        it only run once.
/// sync: synchronously/blocking call the register function, most of the register shouldn't
///       be sync since calling a ThreadsafeFunction is async, for now it's only used by
///       execute_module, which strongly required sync call.
macro_rules! define_register {
  ($name:ident, tap = $tap_name:ident<$arg:ty, Promise<$promise_ret:ty>> @ $tap_hook:ty, cache = $cache:literal, kind = $kind:expr, skip = $skip:tt,) => {
    define_register!(@BASE_PROMISE $name, $tap_name<$arg, $promise_ret>, $cache);
    define_register!(@SKIP $name, $arg, Promise<$promise_ret>, $cache, $skip);
    define_register!(@INTERCEPTOR $name, $tap_name, $tap_hook, $cache, $kind);
  };
  ($name:ident, tap = $tap_name:ident<$arg:ty, $ret:ty> @ $tap_hook:ty, cache = $cache:literal, kind = $kind:expr, skip = $skip:tt,) => {
    define_register!(@BASE $name, $tap_name<$arg, $ret>, $cache);
    define_register!(@SKIP $name, $arg, $ret, $cache, $skip);
    define_register!(@INTERCEPTOR $name, $tap_name, $tap_hook, $cache, $kind);
  };
  (@BASE $name:ident, $tap_name:ident<$arg:ty, $ret:ty>, $cache:literal) => {
    #[derive(Clone)]
    pub struct $name {
      inner: RegisterJsTapsInner,
    }

    impl $name {
      pub fn clear_cache(&self) {
        self.inner.clear_cache();
      }
    }

    #[derive(Clone)]
    struct $tap_name {
      function: ThreadsafeJsTapFunction<$arg, $ret>,
      stage: i32,
    }

    impl $tap_name {
      pub fn new(tap: ThreadsafeJsTap) -> Self {
        Self {
          function: ThreadsafeJsTapFunction::new(tap.function),
          stage: tap.stage,
        }
      }
    }
  };
  (@BASE_PROMISE $name:ident, $tap_name:ident<$arg:ty, $ret:ty>, $cache:literal) => {
    #[derive(Clone)]
    pub struct $name {
      inner: RegisterJsTapsInner,
    }

    impl $name {
      pub fn clear_cache(&self) {
        self.inner.clear_cache();
      }
    }

    #[derive(Clone)]
    struct $tap_name {
      function: ThreadsafeJsTapFunction<$arg, Promise<$ret>>,
      stage: i32,
    }

    impl $tap_name {
      pub fn new(tap: ThreadsafeJsTap) -> Self {
        Self {
          function: ThreadsafeJsTapFunction::new(tap.function),
          stage: tap.stage,
        }
      }
    }
  };
  (@SKIP $name:ident, $arg:ty, $ret:ty, $cache:literal, $skip:literal) => {
    impl $name {
      pub fn new(register: RegisterFunction, non_skippable_registers: NonSkippableRegisters) -> Self {
        Self {
          inner: RegisterJsTapsInner::new(register, $skip.then_some(non_skippable_registers), $cache),
        }
      }
    }
  };
  (@INTERCEPTOR $name:ident, $tap_name:ident, $tap_hook:ty, $cache:literal, $kind:expr) => {
    impl Interceptor<$tap_hook> for $name {
      fn is_enabled(&self) -> bool {
        // Evaluate at compile time so a hook that exceeds the bitmap fails to build.
        self.inner.is_enabled(const { $kind.bit() })
      }

      // Match async_trait's boxed return while sharing the registration
      // future across hooks. Only the final batch conversion is hook-specific.
      fn call<'s, 'h, 'f>(
        &'s self,
        hook: &'h $tap_hook,
      ) -> futures::future::BoxFuture<'f, rspack_error::Result<Vec<<$tap_hook as Hook>::Tap>>>
      where
        's: 'f,
        'h: 'f,
        Self: 'f,
      {
        fn into_taps(js_taps: RegisterFunctionOutput) -> Vec<<$tap_hook as Hook>::Tap> {
          let mut taps = Vec::with_capacity(js_taps.len());
          taps.extend(
            js_taps
              .into_iter()
              .map(|tap| Box::new($tap_name::new(tap)) as <$tap_hook as Hook>::Tap),
          );
          taps
        }
        self.inner.register_taps(hook.tap_stages(), into_taps)
      }
    }
  };
}

#[napi]
#[derive(Debug, PartialEq, Eq)]
pub enum RegisterJsTapKind {
  CompilerThisCompilation,
  CompilerCompilation,
  CompilerMake,
  CompilerFinishMake,
  CompilerAfterCompile,
  CompilerShouldEmit,
  CompilerEmit,
  CompilerAfterEmit,
  CompilerAssetEmitted,
  CompilationBuildModule,
  CompilationStillValidModule,
  CompilationSucceedModule,
  CompilationExecuteModule,
  CompilationFinishModules,
  CompilationOptimizeModules,
  CompilationAfterOptimizeModules,
  CompilationOptimizeTree,
  CompilationOptimizeChunkModules,
  CompilationBeforeModuleIds,
  CompilationAdditionalTreeRuntimeRequirements,
  CompilationRuntimeRequirementInTree,
  CompilationRuntimeModule,
  CompilationChunkHash,
  CompilationChunkAsset,
  CompilationProcessAssets,
  CompilationAfterProcessAssets,
  CompilationSeal,
  CompilationAfterSeal,
  NormalModuleFactoryBeforeResolve,
  NormalModuleFactoryFactorize,
  NormalModuleFactoryResolve,
  NormalModuleFactoryAfterResolve,
  NormalModuleFactoryCreateModule,
  NormalModuleFactoryResolveForScheme,
  ContextModuleFactoryBeforeResolve,
  ContextModuleFactoryAfterResolve,
  ExternalModuleChunkCondition,
  JavascriptModulesChunkHash,
  HtmlPluginBeforeAssetTagGeneration,
  HtmlPluginAlterAssetTags,
  HtmlPluginAlterAssetTagGroups,
  HtmlPluginAfterTemplateExecution,
  HtmlPluginBeforeEmit,
  HtmlPluginAfterEmit,
  RuntimePluginCreateScript,
  RuntimePluginCreateLink,
  RuntimePluginLinkPreload,
  RuntimePluginLinkPrefetch,
  RealContentHashPluginUpdateHash,
  RsdoctorPluginModuleGraph,
  RsdoctorPluginChunkGraph,
  RsdoctorPluginModuleIds,
  RsdoctorPluginModuleSources,
  RsdoctorPluginAssets,
  CompilationOptimizeChunks,
}

impl RegisterJsTapKind {
  const fn bit(self) -> u64 {
    let index = self as u32;
    assert!(
      index < u64::BITS,
      "RegisterJsTapKind exceeds the 64-bit bitmap"
    );
    1u64 << index
  }
}

#[derive(Default, Clone)]
pub struct NonSkippableRegisters(Arc<AtomicU64>);

impl NonSkippableRegisters {
  pub fn set_non_skippable_registers(&self, kinds: Vec<RegisterJsTapKind>) {
    let bits = kinds.into_iter().fold(0, |bits, kind| bits | kind.bit());
    self.0.store(bits, Ordering::Release);
  }

  fn is_non_skippable(&self, bit: u64) -> bool {
    self.0.load(Ordering::Acquire) & bit != 0
  }
}

#[derive(Clone)]
#[napi(object, object_to_js = false)]
pub struct RegisterJsTaps {
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => void); stage: number; }>"
  )]
  pub register_compiler_this_compilation_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => void); stage: number; }>"
  )]
  pub register_compiler_compilation_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => Promise<void>); stage: number; }>"
  )]
  pub register_compiler_make_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => void); stage: number; }>"
  )]
  pub register_compiler_finish_make_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => Promise<void>); stage: number; }>"
  )]
  pub register_compiler_after_compile_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => boolean | undefined); stage: number; }>"
  )]
  pub register_compiler_should_emit_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => Promise<void>); stage: number; }>"
  )]
  pub register_compiler_emit_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => Promise<void>); stage: number; }>"
  )]
  pub register_compiler_after_emit_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAssetEmittedArgs) => Promise<void>); stage: number; }>"
  )]
  pub register_compiler_asset_emitted_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((module: Module, hasParallelLoaders: boolean) => void); stage: number; }>"
  )]
  pub register_compilation_build_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: Module) => void); stage: number; }>"
  )]
  pub register_compilation_still_valid_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: Module) => void); stage: number; }>"
  )]
  pub register_compilation_succeed_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsExecuteModuleArg) => void); stage: number; }>"
  )]
  pub register_compilation_execute_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAdditionalTreeRuntimeRequirementsArg) => JsAdditionalTreeRuntimeRequirementsResult | undefined); stage: number; }>"
  )]
  pub register_compilation_additional_tree_runtime_requirements_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRuntimeRequirementInTreeArg) => JsRuntimeRequirementInTreeResult | undefined); stage: number; }>"
  )]
  pub register_compilation_runtime_requirement_in_tree_taps: RegisterFunction,

  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRuntimeModuleArg) => JsRuntimeModule | undefined); stage: number; }>"
  )]
  pub register_compilation_runtime_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => Promise<void>); stage: number; }>"
  )]
  pub register_compilation_finish_modules_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => boolean | undefined); stage: number; }>"
  )]
  pub register_compilation_optimize_modules_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => boolean | undefined); stage: number; }>"
  )]
  pub register_compilation_optimize_chunks_taps: RegisterFunction,
  #[napi(ts_type = "(stages: Array<number>) => Array<{ function: (() => void); stage: number; }>")]
  pub register_compilation_after_optimize_modules_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => Promise<void>); stage: number; }>"
  )]
  pub register_compilation_optimize_tree_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_compilation_optimize_chunk_modules_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsBeforeModuleIdsArg) => JsBeforeModuleIdsResult); stage: number; }>"
  )]
  pub register_compilation_before_module_ids_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: Chunk) => Buffer); stage: number; }>"
  )]
  pub register_compilation_chunk_hash_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsChunkAssetArgs) => void); stage: number; }>"
  )]
  pub register_compilation_chunk_asset_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => Promise<void>); stage: number; }>"
  )]
  pub register_compilation_process_assets_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCompilation) => void); stage: number; }>"
  )]
  pub register_compilation_after_process_assets_taps: RegisterFunction,
  #[napi(ts_type = "(stages: Array<number>) => Array<{ function: (() => void); stage: number; }>")]
  pub register_compilation_seal_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: (() => Promise<void>); stage: number; }>"
  )]
  pub register_compilation_after_seal_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsResolveData) => Promise<[boolean | undefined, JsResolveData]>); stage: number; }>"
  )]
  pub register_normal_module_factory_before_resolve_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsResolveData) => Promise<JsResolveData>); stage: number; }>"
  )]
  pub register_normal_module_factory_factorize_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsResolveData) => Promise<JsResolveData>); stage: number; }>"
  )]
  pub register_normal_module_factory_resolve_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsResolveForSchemeArgs) => Promise<[boolean | undefined, JsResourceDataUpdate]>); stage: number; }>"
  )]
  pub register_normal_module_factory_resolve_for_scheme_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsResolveData) => Promise<[boolean | undefined, JsResolveData]>); stage: number; }>"
  )]
  pub register_normal_module_factory_after_resolve_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsNormalModuleFactoryCreateModuleArgs) => Promise<void>); stage: number; }>"
  )]
  pub register_normal_module_factory_create_module_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: false | JsContextModuleFactoryBeforeResolveData) => Promise<false | JsContextModuleFactoryBeforeResolveData>); stage: number; }>"
  )]
  pub register_context_module_factory_before_resolve_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: false | JsContextModuleFactoryAfterResolveData) => Promise<false | JsContextModuleFactoryAfterResolveData>); stage: number; }>"
  )]
  pub register_context_module_factory_after_resolve_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((chunk: Chunk) => boolean | undefined); stage: number; }>"
  )]
  pub register_external_module_chunk_condition_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: Chunk) => Buffer); stage: number; }>"
  )]
  pub register_javascript_modules_chunk_hash_taps: RegisterFunction,
  // html plugin
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsBeforeAssetTagGenerationData) => JsBeforeAssetTagGenerationData); stage: number; }>"
  )]
  pub register_html_plugin_before_asset_tag_generation_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAlterAssetTagsData) => JsAlterAssetTagsData); stage: number; }>"
  )]
  pub register_html_plugin_alter_asset_tags_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAlterAssetTagGroupsData) => JsAlterAssetTagGroupsData); stage: number; }>"
  )]
  pub register_html_plugin_alter_asset_tag_groups_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAfterTemplateExecutionData) => JsAfterTemplateExecutionData); stage: number; }>"
  )]
  pub register_html_plugin_after_template_execution_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsBeforeEmitData) => JsBeforeEmitData); stage: number; }>"
  )]
  pub register_html_plugin_before_emit_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsAfterEmitData) => JsAfterEmitData); stage: number; }>"
  )]
  pub register_html_plugin_after_emit_taps: RegisterFunction,
  // runtime plugin
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCreateScriptData) => String); stage: number; }>"
  )]
  pub register_runtime_plugin_create_script_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsLinkPreloadData) => String); stage: number; }>"
  )]
  pub register_runtime_plugin_create_link_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsCreateLinkData) => String); stage: number; }>"
  )]
  pub register_runtime_plugin_link_preload_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsLinkPrefetchData) => String); stage: number; }>"
  )]
  pub register_runtime_plugin_link_prefetch_taps: RegisterFunction,
  // real content hash plugin
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((data: JsRealContentHashPluginUpdateHashData) => string | undefined); stage: number; }>"
  )]
  pub register_real_content_hash_plugin_update_hash_taps: RegisterFunction,
  // rsdoctor plugin
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRsdoctorModuleGraph) => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_rsdoctor_plugin_module_graph_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRsdoctorChunkGraph) => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_rsdoctor_plugin_chunk_graph_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRsdoctorModuleIdsPatch) => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_rsdoctor_plugin_module_ids_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRsdoctorModuleSourcesPatch) => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_rsdoctor_plugin_module_sources_taps: RegisterFunction,
  #[napi(
    ts_type = "(stages: Array<number>) => Array<{ function: ((arg: JsRsdoctorAssetPatch) => Promise<boolean | undefined>); stage: number; }>"
  )]
  pub register_rsdoctor_plugin_assets_taps: RegisterFunction,
}

/* Compiler Hooks */
// `cache = false, skip = false` makes every `thisCompilation` call wait for the
// JS thread. `Compiler::compile` relies on that to free the previous assets.
define_register!(
  RegisterCompilerThisCompilationTaps,
  tap = CompilerThisCompilationTap<JsCompilationWrapper, ()> @ CompilerThisCompilationHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerThisCompilation,
  skip = false,
);
define_register!(
  RegisterCompilerCompilationTaps,
  tap = CompilerCompilationTap<JsCompilationWrapper, ()> @ CompilerCompilationHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerCompilation,
  skip = true,
);
define_register!(
  RegisterCompilerMakeTaps,
  tap = CompilerMakeTap<JsCompilationWrapper, Promise<()>> @ CompilerMakeHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerMake,
  skip = true,
);
define_register!(
  RegisterCompilerFinishMakeTaps,
  tap = CompilerFinishMakeTap<JsCompilationWrapper, Promise<()>> @ CompilerFinishMakeHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerFinishMake,
  skip = true,
);
define_register!(
  RegisterCompilerAfterCompileTaps,
  tap = CompilerAfterCompileTap<JsCompilationWrapper, Promise<()>> @ CompilerAfterCompileHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerAfterCompile,
  skip = true,
);
define_register!(
  RegisterCompilerShouldEmitTaps,
  tap = CompilerShouldEmitTap<JsCompilationWrapper, Option<bool>> @ CompilerShouldEmitHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerShouldEmit,
  skip = true,
);
define_register!(
  RegisterCompilerEmitTaps,
  tap = CompilerEmitTap<(), Promise<()>> @ CompilerEmitHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerEmit,
  skip = true,
);
define_register!(
  RegisterCompilerAfterEmitTaps,
  tap = CompilerAfterEmitTap<(), Promise<()>> @ CompilerAfterEmitHook,
  cache = false,
  kind = RegisterJsTapKind::CompilerAfterEmit,
  skip = true,
);
define_register!(
  RegisterCompilerAssetEmittedTaps,
  tap = CompilerAssetEmittedTap<JsAssetEmittedArgs, Promise<()>> @ CompilerAssetEmittedHook,
  cache = true,
  kind = RegisterJsTapKind::CompilerAssetEmitted,
  skip = true,
);

/* Compilation Hooks */
define_register!(
  RegisterCompilationBuildModuleTaps,
  tap = CompilationBuildModuleTap<FnArgs<(ModuleObject, bool)>, ()> @ CompilationBuildModuleHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationBuildModule,
  skip = true,
);
define_register!(
  RegisterCompilationStillValidModuleTaps,
  tap = CompilationStillValidModuleTap<ModuleObject, ()> @ CompilationStillValidModuleHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationStillValidModule,
  skip = true,
);
define_register!(
  RegisterCompilationSucceedModuleTaps,
  tap = CompilationSucceedModuleTap<ModuleObject, ()> @ CompilationSucceedModuleHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationSucceedModule,
  skip = true,
);
define_register!(
  RegisterCompilationExecuteModuleTaps,
  tap = CompilationExecuteModuleTap<JsExecuteModuleArg, ()> @ CompilationExecuteModuleHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationExecuteModule,
  skip = true,
);
define_register!(
  RegisterCompilationFinishModulesTaps,
  tap = CompilationFinishModulesTap<JsCompilationWrapper, Promise<()>> @ CompilationFinishModulesHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationFinishModules,
  skip = true,
);
define_register!(
  RegisterCompilationOptimizeModulesTaps,
  tap = CompilationOptimizeModulesTap<(), Option<bool>> @ CompilationOptimizeModulesHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationOptimizeModules,
  skip = true,
);
define_register!(
  RegisterCompilationOptimizeChunksTaps,
  tap = CompilationOptimizeChunksTap<(), Option<bool>> @ CompilationOptimizeChunksHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationOptimizeChunks,
  skip = true,
);
define_register!(
  RegisterCompilationAfterOptimizeModulesTaps,
  tap = CompilationAfterOptimizeModulesTap<(), ()> @ CompilationAfterOptimizeModulesHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationAfterOptimizeModules,
  skip = true,
);
define_register!(
  RegisterCompilationOptimizeTreeTaps,
  tap = CompilationOptimizeTreeTap<(), Promise<()>> @ CompilationOptimizeTreeHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationOptimizeTree,
  skip = true,
);
define_register!(
  RegisterCompilationOptimizeChunkModulesTaps,
  tap = CompilationOptimizeChunkModulesTap<(), Promise<Option<bool>>> @ CompilationOptimizeChunkModulesHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationOptimizeChunkModules,
  skip = true,
);
define_register!(
  RegisterCompilationBeforeModuleIdsTaps,
  tap = CompilationBeforeModuleIdsTap<JsBeforeModuleIdsArg, JsBeforeModuleIdsResult> @ CompilationBeforeModuleIdsHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationBeforeModuleIds,
  skip = true,
);
define_register!(
  RegisterCompilationAdditionalTreeRuntimeRequirementsTaps,
  tap = CompilationAdditionalTreeRuntimeRequirementsTap<JsAdditionalTreeRuntimeRequirementsArg, Option<JsAdditionalTreeRuntimeRequirementsResult>> @ CompilationAdditionalTreeRuntimeRequirementsHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationAdditionalTreeRuntimeRequirements,
  skip = true,
);
define_register!(
  RegisterCompilationRuntimeRequirementInTreeTaps,
  tap = CompilationRuntimeRequirementInTreeTap<JsRuntimeRequirementInTreeArg, Option<JsRuntimeRequirementInTreeResult>> @ CompilationRuntimeRequirementInTreeHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationRuntimeRequirementInTree,
  skip = true,
);
define_register!(
  RegisterCompilationRuntimeModuleTaps,
  tap = CompilationRuntimeModuleTap<JsRuntimeModuleArg, Option<JsRuntimeModule>> @ CompilationRuntimeModuleHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationRuntimeModule,
  skip = true,
);
define_register!(
  RegisterCompilationChunkHashTaps,
  tap = CompilationChunkHashTap<ChunkWrapper, Buffer> @ CompilationChunkHashHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationChunkHash,
  skip = true,
);
define_register!(
  RegisterCompilationChunkAssetTaps,
  tap = CompilationChunkAssetTap<JsChunkAssetArgs, ()> @ CompilationChunkAssetHook,
  cache = true,
  kind = RegisterJsTapKind::CompilationChunkAsset,
  skip = true,
);
define_register!(
  RegisterCompilationProcessAssetsTaps,
  tap = CompilationProcessAssetsTap<JsCompilationWrapper, Promise<()>> @ CompilationProcessAssetsHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationProcessAssets,
  skip = true,
);
define_register!(
  RegisterCompilationAfterProcessAssetsTaps,
  tap = CompilationAfterProcessAssetsTap<JsCompilationWrapper, ()> @ CompilationAfterProcessAssetsHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationAfterProcessAssets,
  skip = true,
);
define_register!(
  RegisterCompilationSealTaps,
  tap = CompilationSealTap<(), ()> @ CompilationSealHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationSeal,
  skip = true,
);
define_register!(
  RegisterCompilationAfterSealTaps,
  tap = CompilationAfterSealTap<(), Promise<()>> @ CompilationAfterSealHook,
  cache = false,
  kind = RegisterJsTapKind::CompilationAfterSeal,
  skip = true,
);

/* NormalModuleFactory Hooks */
define_register!(
  RegisterNormalModuleFactoryBeforeResolveTaps,
  tap = NormalModuleFactoryBeforeResolveTap<JsResolveData, Promise<(Option<bool>, JsResolveData)>> @ NormalModuleFactoryBeforeResolveHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryBeforeResolve,
  skip = true,
);
define_register!(
  RegisterNormalModuleFactoryFactorizeTaps,
  tap = NormalModuleFactoryFactorizeTap<JsResolveData, Promise<JsResolveData>> @ NormalModuleFactoryFactorizeHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryFactorize,
  skip = true,
);
define_register!(
  RegisterNormalModuleFactoryResolveTaps,
  tap = NormalModuleFactoryResolveTap<JsResolveData, Promise<JsResolveData>> @ NormalModuleFactoryResolveHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryResolve,
  skip = true,
);
define_register!(
  RegisterNormalModuleFactoryResolveForSchemeTaps,
  tap = NormalModuleFactoryResolveForSchemeTap<JsResolveForSchemeArgs, Promise<JsResolveForSchemeOutput>> @ NormalModuleFactoryResolveForSchemeHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryResolveForScheme,
  skip = true,
);
define_register!(
  RegisterNormalModuleFactoryAfterResolveTaps,
  tap = NormalModuleFactoryAfterResolveTap<JsResolveData, Promise<(Option<bool>, JsResolveData)>> @ NormalModuleFactoryAfterResolveHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryAfterResolve,
  skip = true,
);
define_register!(
  RegisterNormalModuleFactoryCreateModuleTaps,
  tap = NormalModuleFactoryCreateModuleTap<JsNormalModuleFactoryCreateModuleArgs, Promise<()>> @ NormalModuleFactoryCreateModuleHook,
  cache = true,
  kind = RegisterJsTapKind::NormalModuleFactoryCreateModule,
  skip = true,
);

/* ContextModuleFactory Hooks */
define_register!(
  RegisterContextModuleFactoryBeforeResolveTaps,
  tap = ContextModuleFactoryBeforeResolveTap<JsContextModuleFactoryBeforeResolveResult, Promise<JsContextModuleFactoryBeforeResolveResult>> @ ContextModuleFactoryBeforeResolveHook,
  cache = true,
  kind = RegisterJsTapKind::ContextModuleFactoryBeforeResolve,
  skip = true,
);
define_register!(
  RegisterContextModuleFactoryAfterResolveTaps,
  tap = ContextModuleFactoryAfterResolveTap<JsContextModuleFactoryAfterResolveResult, Promise<JsContextModuleFactoryAfterResolveResult>> @ ContextModuleFactoryAfterResolveHook,
  cache = true,
  kind = RegisterJsTapKind::ContextModuleFactoryAfterResolve,
  skip = true,
);

/* ExternalModule Hooks */
define_register!(
  RegisterExternalModuleChunkConditionTaps,
  tap = ExternalModuleChunkConditionTap<ChunkWrapper, Option<bool>> @ ExternalModuleChunkConditionHook,
  cache = true,
  kind = RegisterJsTapKind::ExternalModuleChunkCondition,
  skip = true,
);
/* JavascriptModules Hooks */
define_register!(
  RegisterJavascriptModulesChunkHashTaps,
  tap = JavascriptModulesChunkHashTap<ChunkWrapper, Buffer> @ JavascriptModulesChunkHashHook,
  cache = true,
  kind = RegisterJsTapKind::JavascriptModulesChunkHash,
  skip = true,
);

/* HtmlPlugin Hooks */
define_register!(
  RegisterHtmlPluginBeforeAssetTagGenerationTaps,
  tap = HtmlPluginBeforeAssetTagGenerationTap<JsBeforeAssetTagGenerationData, Promise<JsBeforeAssetTagGenerationData>> @ HtmlPluginBeforeAssetTagGenerationHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginBeforeAssetTagGeneration,
  skip = true,
);

define_register!(
  RegisterHtmlPluginAlterAssetTagsTaps,
  tap = HtmlPluginAlterAssetTagsTap<JsAlterAssetTagsData, Promise<JsAlterAssetTagsData>> @ HtmlPluginAlterAssetTagsHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginAlterAssetTags,
  skip = true,
);

define_register!(
  RegisterHtmlPluginAlterAssetTagGroupsTaps,
  tap = HtmlPluginAlterAssetTagGroupsTap<JsAlterAssetTagGroupsData, Promise<JsAlterAssetTagGroupsData>> @ HtmlPluginAlterAssetTagGroupsHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginAlterAssetTagGroups,
  skip = true,
);

define_register!(
  RegisterHtmlPluginAfterTemplateExecutionTaps,
  tap = HtmlPluginAfterTemplateExecutionTap<JsAfterTemplateExecutionData, Promise<JsAfterTemplateExecutionData>> @ HtmlPluginAfterTemplateExecutionHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginAfterTemplateExecution,
  skip = true,
);

define_register!(
  RegisterHtmlPluginBeforeEmitTaps,
  tap = HtmlPluginBeforeEmitTap<JsBeforeEmitData, Promise<JsBeforeEmitData>> @ HtmlPluginBeforeEmitHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginBeforeEmit,
  skip = true,
);

define_register!(
  RegisterHtmlPluginAfterEmitTaps,
  tap = HtmlPluginAfterEmitTap<JsAfterEmitData, Promise<JsAfterEmitData>> @ HtmlPluginAfterEmitHook,
  cache = true,
  kind = RegisterJsTapKind::HtmlPluginAfterEmit,
  skip = true,
);
define_register!(
  RegisterRuntimePluginCreateScriptTaps,
  tap = RuntimePluginCreateScriptTap<JsCreateScriptData, Option<String>> @ RuntimePluginCreateScriptHook,
  cache = true,
  kind = RegisterJsTapKind::RuntimePluginCreateScript,
  skip = true,
);
define_register!(
  RegisterRuntimePluginCreateLinkTaps,
  tap = RuntimePluginCreateLinkTap<JsCreateLinkData, Option<String>> @ RuntimePluginCreateLinkHook,
  cache = true,
  kind = RegisterJsTapKind::RuntimePluginCreateLink,
  skip = true,
);
define_register!(
  RegisterRuntimePluginLinkPreloadTaps,
  tap = RuntimePluginLinkPreloadTap<JsLinkPreloadData, Option<String>> @ RuntimePluginLinkPreloadHook,
  cache = true,
  kind = RegisterJsTapKind::RuntimePluginLinkPreload,
  skip = true,
);
define_register!(
  RegisterRuntimePluginLinkPrefetchTaps,
  tap = RuntimePluginLinkPrefetchTap<JsLinkPrefetchData, Option<String>> @ RuntimePluginLinkPrefetchHook,
  cache = true,
  kind = RegisterJsTapKind::RuntimePluginLinkPrefetch,
  skip = true,
);

/* RealContentHashPlugin Hooks */
define_register!(
  RegisterRealContentHashPluginUpdateHashTaps,
  tap = RealContentHashPluginUpdateHashTap<JsRealContentHashPluginUpdateHashData, Option<String>> @ RealContentHashPluginUpdateHashHook,
  cache = true,
  kind = RegisterJsTapKind::RealContentHashPluginUpdateHash,
  skip = false,
);

/* Rsdoctor Plugin Hooks */
define_register!(
  RegisterRsdoctorPluginModuleGraphTaps,
  tap = RsdoctorPluginModuleGraphTap<JsRsdoctorModuleGraph, Promise<Option<bool>>> @ RsdoctorPluginModuleGraphHook,
  cache = true,
  kind = RegisterJsTapKind::RsdoctorPluginModuleGraph,
  skip = true,
);

define_register!(
  RegisterRsdoctorPluginChunkGraphTaps,
  tap = RsdoctorPluginChunkGraphTap<JsRsdoctorChunkGraph, Promise<Option<bool>>> @ RsdoctorPluginChunkGraphHook,
  cache = true,
  kind = RegisterJsTapKind::RsdoctorPluginChunkGraph,
  skip = true,
);

define_register!(
  RegisterRsdoctorPluginAssetsTaps,
  tap = RsdoctorPluginAssetsTap<JsRsdoctorAssetPatch, Promise<Option<bool>>> @ RsdoctorPluginAssetsHook,
  cache = true,
  kind = RegisterJsTapKind::RsdoctorPluginAssets,
  skip = true,
);

define_register!(
  RegisterRsdoctorPluginModuleIdsTaps,
  tap = RsdoctorPluginModuleIdsTap<JsRsdoctorModuleIdsPatch, Promise<Option<bool>>> @ RsdoctorPluginModuleIdsHook,
  cache = true,
  kind = RegisterJsTapKind::RsdoctorPluginModuleIds,
  skip = true,
);

define_register!(
  RegisterRsdoctorPluginModuleSourcesTaps,
  tap = RsdoctorPluginModuleSourcesTap<JsRsdoctorModuleSourcesPatch, Promise<Option<bool>>> @ RsdoctorPluginModuleSourcesHook,
  cache = true,
  kind = RegisterJsTapKind::RsdoctorPluginModuleSources,
  skip = true,
);

#[async_trait]
impl CompilerThisCompilation for CompilerThisCompilationTap {
  async fn run(
    &self,
    compilation: &mut Compilation,
    _: &mut CompilationParams,
  ) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_sync(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerCompilation for CompilerCompilationTap {
  async fn run(
    &self,
    compilation: &mut Compilation,
    _: &mut CompilationParams,
  ) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_sync(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerMake for CompilerMakeTap {
  async fn run(&self, compilation: &mut Compilation) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_promise(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerFinishMake for CompilerFinishMakeTap {
  async fn run(&self, compilation: &mut Compilation) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_promise(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerAfterCompile for CompilerAfterCompileTap {
  async fn run(&self, compilation: &mut Compilation) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_promise(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerShouldEmit for CompilerShouldEmitTap {
  async fn run(&self, compilation: &mut Compilation) -> rspack_error::Result<Option<bool>> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_sync(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerEmit for CompilerEmitTap {
  async fn run(&self, _compilation: &mut Compilation) -> rspack_error::Result<()> {
    self.function.call_with_promise(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerAfterEmit for CompilerAfterEmitTap {
  async fn run(&self, _compilation: &mut Compilation) -> rspack_error::Result<()> {
    self.function.call_with_promise(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilerAssetEmitted for CompilerAssetEmittedTap {
  async fn run(
    &self,
    _compilation: &Compilation,
    filename: &str,
    info: &AssetEmittedInfo,
  ) -> rspack_error::Result<()> {
    self
      .function
      .call_with_promise(JsAssetEmittedArgs {
        filename: filename.to_string(),
        output_path: info.output_path.as_str().to_owned(),
        target_path: info.target_path.as_str().to_owned(),
      })
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationBuildModule for CompilationBuildModuleTap {
  async fn run(
    &self,
    compiler_id: CompilerId,
    _compilation_id: CompilationId,
    module: &mut BoxModule,
  ) -> rspack_error::Result<()> {
    let has_parallel_loaders = module
      .downcast_ref::<NormalModule>()
      .is_some_and(NormalModule::has_parallel_js_loaders);
    self
      .function
      .call_with_sync(FnArgs::from((
        ModuleObject::with_mut(module.as_mut(), compiler_id),
        has_parallel_loaders,
      )))
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationStillValidModule for CompilationStillValidModuleTap {
  async fn run(
    &self,
    compiler_id: CompilerId,
    _compilation_id: CompilationId,
    module: &dyn Module,
  ) -> rspack_error::Result<()> {
    self
      .function
      .call_with_sync(ModuleObject::with_ptr(module, compiler_id))
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationSucceedModule for CompilationSucceedModuleTap {
  async fn run(
    &self,
    compiler_id: CompilerId,
    _compilation_id: CompilationId,
    module: &mut BoxModule,
  ) -> rspack_error::Result<()> {
    self
      .function
      .call_with_sync(ModuleObject::with_mut(module.as_mut(), compiler_id))
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationExecuteModule for CompilationExecuteModuleTap {
  async fn run(
    &self,
    entry: &ModuleIdentifier,
    runtime_modules: &[Identifier],
    code_generation_results: &BindingCell<rspack_core::CodeGenerationResults>,
    id: &ExecuteModuleId,
  ) -> rspack_error::Result<()> {
    self
      .function
      .call_with_sync(JsExecuteModuleArg {
        entry: entry.to_string(),
        runtime_modules: runtime_modules.iter().map(|id| id.to_string()).collect(),
        codegen_results: code_generation_results.as_ref().into(),
        id: *id,
      })
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationFinishModules for CompilationFinishModulesTap {
  async fn run(
    &self,
    compilation: &Compilation,
    _async_modules_artifact: &mut AsyncModulesArtifact,
    exports_info_artifact: &mut rspack_core::ExportsInfoArtifact,
    _side_effects_state_artifact: &mut rspack_core::SideEffectsStateArtifact,
  ) -> rspack_error::Result<()> {
    let compiler_context = compilation.compiler_context.clone();
    let previous_ptr_addr = compiler_context
      .exports_info_artifact_ptr()
      .map_or(0usize, |ptr| ptr as usize);
    compiler_context
      .set_exports_info_artifact_ptr(Some(exports_info_artifact as *mut _ as *mut c_void));
    let result = within_compiler_context(compiler_context.clone(), async {
      let compilation = JsCompilationWrapper::new(compilation);
      self.function.call_with_promise(compilation).await
    })
    .await;
    let previous_ptr = if previous_ptr_addr == 0 {
      None
    } else {
      Some(previous_ptr_addr as *mut c_void)
    };
    compiler_context.set_exports_info_artifact_ptr(previous_ptr);
    result
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationOptimizeModules for CompilationOptimizeModulesTap {
  async fn run(
    &self,
    _compilation: &Compilation,
    _circular_modules: &mut CircularModulesInfo,
    _diagnostics: &mut Vec<rspack_error::Diagnostic>,
  ) -> rspack_error::Result<Option<bool>> {
    self.function.call_with_sync(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationAfterOptimizeModules for CompilationAfterOptimizeModulesTap {
  async fn run(&self, _compilation: &Compilation) -> rspack_error::Result<()> {
    self.function.call_with_sync(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationOptimizeChunks for CompilationOptimizeChunksTap {
  async fn run(&self, _compilation: &mut Compilation) -> rspack_error::Result<Option<bool>> {
    self.function.call_with_sync(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationOptimizeTree for CompilationOptimizeTreeTap {
  async fn run(&self, _compilation: &Compilation) -> rspack_error::Result<()> {
    self.function.call_with_promise(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationOptimizeChunkModules for CompilationOptimizeChunkModulesTap {
  async fn run(&self, _compilation: &mut Compilation) -> rspack_error::Result<Option<bool>> {
    self.function.call_with_promise(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationBeforeModuleIds for CompilationBeforeModuleIdsTap {
  async fn run(
    &self,
    compilation: &Compilation,
    modules: &IdentifierSet,
    preserved_module_ids: &mut ModuleIdsArtifact,
  ) -> rspack_error::Result<()> {
    let arg = JsBeforeModuleIdsArg::new(compilation, modules);
    let result: JsBeforeModuleIdsResult = self.function.call_with_sync(arg).await?;

    for (identifier_str, id) in result.assignments {
      let identifier = ModuleIdentifier::from(identifier_str.as_str());
      let module_id = match id {
        Either::A(s) => ModuleId::from(s),
        Either::B(n) => ModuleId::from(n),
      };
      ChunkGraph::set_module_id(preserved_module_ids, identifier, module_id);
    }

    Ok(())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationAdditionalTreeRuntimeRequirements
  for CompilationAdditionalTreeRuntimeRequirementsTap
{
  async fn run(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    runtime_requirements: &mut RuntimeGlobals,
    _runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
  ) -> rspack_error::Result<()> {
    let arg = JsAdditionalTreeRuntimeRequirementsArg {
      chunk: ChunkWrapper::new(*chunk_ukey, compilation),
      runtime_requirements: JsRuntimeGlobals::from(*runtime_requirements),
    };
    let result = self.function.call_with_sync(arg).await?;
    if let Some(result) = result {
      runtime_requirements.insert(
        result
          .as_runtime_globals()
          .difference(*runtime_requirements),
      );
    }
    Ok(())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationRuntimeRequirementInTree for CompilationRuntimeRequirementInTreeTap {
  async fn run(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    all_runtime_requirements: &RuntimeGlobals,
    runtime_requirements: &RuntimeGlobals,
    runtime_requirements_mut: &mut RuntimeGlobals,
    _runtime_modules_to_add: &mut Vec<(ChunkUkey, Box<dyn RuntimeModule>)>,
  ) -> rspack_error::Result<Option<()>> {
    let arg = JsRuntimeRequirementInTreeArg {
      chunk: ChunkWrapper::new(*chunk_ukey, compilation),
      all_runtime_requirements: JsRuntimeGlobals::from(*all_runtime_requirements),
      runtime_requirements: JsRuntimeGlobals::from(*runtime_requirements),
    };
    let result = self.function.call_with_sync(arg).await?;
    if let Some(result) = result {
      runtime_requirements_mut.extend(
        result
          .as_runtime_globals()
          .difference(*all_runtime_requirements),
      );
    }
    Ok(None)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationRuntimeModule for CompilationRuntimeModuleTap {
  async fn run(
    &self,
    compilation: &Compilation,
    m: &ModuleIdentifier,
    chunk_ukey: &ChunkUkey,
    runtime_modules: &mut IdentifierMap<Box<dyn RuntimeModule>>,
  ) -> rspack_error::Result<()> {
    let Some(module) = runtime_modules.get(m) else {
      return Ok(());
    };
    let legacy = compilation.runtime_template.render_mode().is_legacy();
    // Reuse the JS generator's output for bridge detection if the hook leaves it unchanged.
    let source_string = if !legacy
      && !module.full_hash()
      && !module.dependent_hash()
      && let Some(source) = module.generated_source_for_bridge(compilation)
      && module.get_custom_source().is_none()
    {
      source.await?.source().into_string_lossy().into_owned()
    } else {
      let runtime_template = compilation
        .runtime_template
        .create_runtime_module_code_template();
      let context = RuntimeModuleGenerateContext {
        compilation,
        runtime_template: &runtime_template,
      };
      module.generate(&context).await?
    };
    let runtime_module_prefix = if legacy {
      "webpack/runtime/"
    } else {
      "rspack/runtime/"
    };
    let arg = JsRuntimeModuleArg {
      module: JsRuntimeModule {
        source: Some(JsSourceToJs::from(source_string)),
        module_identifier: module.identifier().to_string(),
        constructor_name: module.get_constructor_name(),
        name: module
          .name()
          .as_str()
          .cow_replace(runtime_module_prefix, "")
          .into_owned(),
        stage: module.stage().into(),
        isolate: module.should_isolate(compilation.options.experiments.runtime_mode),
      },
      chunk: ChunkWrapper::new(*chunk_ukey, compilation),
    };
    if let Some(module) = self.function.call_with_sync(arg).await?
      && let Some(source) = module.source
    {
      let module = runtime_modules.get_mut(m).expect("should have module");
      match source.source {
        napi::Either::A(string) => {
          module.set_custom_source(string);
        }
        napi::Either::B(buffer) => {
          module.set_custom_source(String::from_utf8_lossy(&buffer).into_owned());
        }
      }
    }
    Ok(())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationChunkHash for CompilationChunkHashTap {
  async fn run(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    hasher: &mut RspackHasher,
  ) -> rspack_error::Result<()> {
    let result = self
      .function
      .call_with_sync(ChunkWrapper::new(*chunk_ukey, compilation))
      .await?;
    hasher.write(&result);
    Ok(())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationChunkAsset for CompilationChunkAssetTap {
  async fn run(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    file: &str,
  ) -> rspack_error::Result<()> {
    self
      .function
      .call_with_sync(JsChunkAssetArgs {
        chunk: ChunkWrapper::new(*chunk_ukey, compilation),
        filename: file.to_string(),
      })
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationProcessAssets for CompilationProcessAssetsTap {
  async fn run(&self, compilation: &mut Compilation) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_promise(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationAfterProcessAssets for CompilationAfterProcessAssetsTap {
  async fn run(
    &self,
    compilation: &Compilation,
    _diagnostics: &mut Vec<Diagnostic>,
  ) -> rspack_error::Result<()> {
    let compilation = JsCompilationWrapper::new(compilation);
    self.function.call_with_sync(compilation).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationSeal for CompilationSealTap {
  async fn run(
    &self,
    _compilation: &Compilation,
    _diagnostics: &mut Vec<Diagnostic>,
  ) -> rspack_error::Result<()> {
    self.function.call_with_sync(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl CompilationAfterSeal for CompilationAfterSealTap {
  async fn run(&self, _compilation: &Compilation) -> rspack_error::Result<()> {
    self.function.call_with_promise(()).await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryBeforeResolve for NormalModuleFactoryBeforeResolveTap {
  async fn run(&self, data: &mut ModuleFactoryCreateData) -> rspack_error::Result<Option<bool>> {
    match self
      .function
      .call_with_promise(JsResolveData::from_nmf_data(data, None))
      .await
    {
      Ok((ret, resolve_data)) => {
        resolve_data.update_nmf_data(data, None);
        Ok(ret)
      }
      Err(err) => Err(err),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryFactorize for NormalModuleFactoryFactorizeTap {
  async fn run(
    &self,
    data: &mut ModuleFactoryCreateData,
  ) -> rspack_error::Result<Option<BoxModule>> {
    match self
      .function
      .call_with_promise(JsResolveData::from_nmf_data(data, None))
      .await
    {
      Ok(resolve_data) => {
        resolve_data.update_nmf_data(data, None);
        Ok(None)
      }
      Err(err) => Err(err),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryResolve for NormalModuleFactoryResolveTap {
  async fn run(
    &self,
    data: &mut ModuleFactoryCreateData,
  ) -> rspack_error::Result<Option<NormalModuleFactoryResolveResult>> {
    match self
      .function
      .call_with_promise(JsResolveData::from_nmf_data(data, None))
      .await
    {
      Ok(resolve_data) => {
        resolve_data.update_nmf_data(data, None);
        Ok(None)
      }
      Err(err) => Err(err),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryResolveForScheme for NormalModuleFactoryResolveForSchemeTap {
  async fn run(
    &self,
    data: &mut ModuleFactoryCreateData,
    resource_data: &mut ResourceData,
    scheme: &Scheme,
  ) -> rspack_error::Result<Option<bool>> {
    let (bail, new_resource_data) = self
      .function
      .call_with_promise(JsResolveForSchemeArgs {
        resource_data: JsResourceData::new(resource_data, data.compiler_id()),
        scheme: scheme.to_string(),
      })
      .await?;
    resource_data.update(
      new_resource_data.resource,
      new_resource_data.path.map(Into::into),
      new_resource_data.query,
      new_resource_data.fragment,
    );
    Ok(bail)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryAfterResolve for NormalModuleFactoryAfterResolveTap {
  async fn run(
    &self,
    data: &mut ModuleFactoryCreateData,
    create_data: &mut NormalModuleCreateData,
  ) -> rspack_error::Result<Option<bool>> {
    match self
      .function
      .call_with_promise(JsResolveData::from_nmf_data(data, Some(create_data)))
      .await
    {
      Ok((ret, new_data)) => {
        new_data.update_nmf_data(data, Some(create_data));
        Ok(ret)
      }
      Err(err) => Err(err),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl NormalModuleFactoryCreateModule for NormalModuleFactoryCreateModuleTap {
  async fn run(
    &self,
    data: &mut ModuleFactoryCreateData,
    create_data: &mut NormalModuleCreateData,
  ) -> rspack_error::Result<Option<BoxModule>> {
    self
      .function
      .call_with_promise(JsNormalModuleFactoryCreateModuleArgs {
        dependency_type: data.dependencies[0].dependency_type().to_string(),
        raw_request: create_data.raw_request.clone(),
        resource_resolve_data: JsResourceData::new(
          create_data.resource_resolve_data(),
          data.compiler_id(),
        ),
        context: data.context.to_string(),
        match_resource: create_data
          .match_resource
          .as_deref()
          .map(|r| r.resource().to_owned()),
      })
      .await?;
    Ok(None)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl ContextModuleFactoryBeforeResolve for ContextModuleFactoryBeforeResolveTap {
  async fn run(&self, result: BeforeResolveResult) -> rspack_error::Result<BeforeResolveResult> {
    let js_result = match result {
      BeforeResolveResult::Ignored => JsContextModuleFactoryBeforeResolveResult::A(false),
      BeforeResolveResult::Data(data) => JsContextModuleFactoryBeforeResolveResult::B(
        JsContextModuleFactoryBeforeResolveDataWrapper::new(data),
      ),
    };
    match self.function.call_with_promise(js_result).await {
      Ok(js_result) => match js_result {
        napi::bindgen_prelude::Either::A(_) => Ok(BeforeResolveResult::Ignored),
        napi::bindgen_prelude::Either::B(js_data) => Ok(BeforeResolveResult::Data(js_data.take())),
      },
      Err(err) => Err(err),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl ContextModuleFactoryAfterResolve for ContextModuleFactoryAfterResolveTap {
  async fn run(&self, result: AfterResolveResult) -> rspack_error::Result<AfterResolveResult> {
    let js_result = match result {
      AfterResolveResult::Ignored => JsContextModuleFactoryAfterResolveResult::A(false),
      AfterResolveResult::Data(data) => JsContextModuleFactoryAfterResolveResult::B(
        JsContextModuleFactoryAfterResolveDataWrapper::new(data),
      ),
    };
    match self.function.call_with_promise(js_result).await? {
      napi::Either::A(_) => Ok(AfterResolveResult::Ignored),
      napi::Either::B(js_data) => Ok(AfterResolveResult::Data(js_data.take())),
    }
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl ExternalModuleChunkCondition for ExternalModuleChunkConditionTap {
  async fn run(
    &self,
    chunk_ukey: &ChunkUkey,
    compilation: &Compilation,
  ) -> rspack_error::Result<Option<bool>> {
    self
      .function
      .call_with_sync(ChunkWrapper::new(*chunk_ukey, compilation))
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}
#[async_trait]
impl JavascriptModulesChunkHash for JavascriptModulesChunkHashTap {
  async fn run(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    hasher: &mut RspackHasher,
  ) -> rspack_error::Result<()> {
    let result = self
      .function
      .call_with_sync(ChunkWrapper::new(*chunk_ukey, compilation))
      .await?;
    hasher.write(&result);
    Ok(())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginBeforeAssetTagGeneration for HtmlPluginBeforeAssetTagGenerationTap {
  async fn run(
    &self,
    data: BeforeAssetTagGenerationData,
  ) -> rspack_error::Result<BeforeAssetTagGenerationData> {
    let result = self
      .function
      .call_with_promise(JsBeforeAssetTagGenerationData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginAlterAssetTags for HtmlPluginAlterAssetTagsTap {
  async fn run(&self, data: AlterAssetTagsData) -> rspack_error::Result<AlterAssetTagsData> {
    let result = self
      .function
      .call_with_promise(JsAlterAssetTagsData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginAlterAssetTagGroups for HtmlPluginAlterAssetTagGroupsTap {
  async fn run(
    &self,
    data: AlterAssetTagGroupsData,
  ) -> rspack_error::Result<AlterAssetTagGroupsData> {
    let result = self
      .function
      .call_with_promise(JsAlterAssetTagGroupsData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginAfterTemplateExecution for HtmlPluginAfterTemplateExecutionTap {
  async fn run(
    &self,
    data: AfterTemplateExecutionData,
  ) -> rspack_error::Result<AfterTemplateExecutionData> {
    let result = self
      .function
      .call_with_promise(JsAfterTemplateExecutionData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginBeforeEmit for HtmlPluginBeforeEmitTap {
  async fn run(&self, data: BeforeEmitData) -> rspack_error::Result<BeforeEmitData> {
    let result = self
      .function
      .call_with_promise(JsBeforeEmitData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl HtmlPluginAfterEmit for HtmlPluginAfterEmitTap {
  async fn run(&self, data: AfterEmitData) -> rspack_error::Result<AfterEmitData> {
    let result = self
      .function
      .call_with_promise(JsAfterEmitData::from(data))
      .await?;
    Ok(result.into())
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RuntimePluginCreateScript for RuntimePluginCreateScriptTap {
  async fn run(&self, mut data: CreateScriptData) -> rspack_error::Result<CreateScriptData> {
    if let Some(code) = self
      .function
      .call_with_sync(JsCreateScriptData::from(data.clone()))
      .await?
    {
      data.code = code;
    }
    Ok(data)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RuntimePluginCreateLink for RuntimePluginCreateLinkTap {
  async fn run<'a>(
    &self,
    compilation: &Compilation,
    mut data: CreateLinkData<'a>,
  ) -> rspack_error::Result<CreateLinkData<'a>> {
    if let Some(code) = self
      .function
      .call_with_sync(JsCreateLinkData::from_data(data.clone(), compilation))
      .await?
    {
      data.code = code;
    }
    Ok(data)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RuntimePluginLinkPreload for RuntimePluginLinkPreloadTap {
  async fn run<'a>(
    &self,
    compilation: &Compilation,
    mut data: LinkPreloadData<'a>,
  ) -> rspack_error::Result<LinkPreloadData<'a>> {
    if let Some(code) = self
      .function
      .call_with_sync(JsLinkPreloadData::from_data(data.clone(), compilation))
      .await?
    {
      data.code = code;
    }
    Ok(data)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RuntimePluginLinkPrefetch for RuntimePluginLinkPrefetchTap {
  async fn run<'a>(
    &self,
    compilation: &Compilation,
    mut data: LinkPrefetchData<'a>,
  ) -> rspack_error::Result<LinkPrefetchData<'a>> {
    if let Some(code) = self
      .function
      .call_with_sync(JsLinkPrefetchData::from_data(data.clone(), compilation))
      .await?
    {
      data.code = code;
    }
    Ok(data)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RealContentHashPluginUpdateHash for RealContentHashPluginUpdateHashTap {
  async fn run(
    &self,
    _compilation: &Compilation,
    assets: &[Arc<dyn rspack_core::rspack_sources::Source>],
    old_hash: &str,
  ) -> rspack_error::Result<Option<String>> {
    let assets = assets
      .iter()
      .map(|asset| Buffer::from(asset.buffer().into_owned()))
      .collect::<Vec<_>>();
    self
      .function
      .call_with_sync(JsRealContentHashPluginUpdateHashData {
        assets,
        old_hash: old_hash.to_string(),
      })
      .await
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RsdoctorPluginModuleGraph for RsdoctorPluginModuleGraphTap {
  async fn run(&self, data: &mut RsdoctorModuleGraph) -> rspack_error::Result<Option<bool>> {
    let data = std::mem::take(data);
    let bail = self
      .function
      .call_with_promise(JsRsdoctorModuleGraph::from(data))
      .await?;
    Ok(bail)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RsdoctorPluginChunkGraph for RsdoctorPluginChunkGraphTap {
  async fn run(&self, data: &mut RsdoctorChunkGraph) -> rspack_error::Result<Option<bool>> {
    let data = std::mem::take(data);
    let bail = self
      .function
      .call_with_promise(JsRsdoctorChunkGraph::from(data))
      .await?;
    Ok(bail)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RsdoctorPluginModuleIds for RsdoctorPluginModuleIdsTap {
  async fn run(&self, data: &mut RsdoctorModuleIdsPatch) -> rspack_error::Result<Option<bool>> {
    let data = std::mem::take(data);
    let bail = self
      .function
      .call_with_promise(JsRsdoctorModuleIdsPatch::from(data))
      .await?;
    Ok(bail)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RsdoctorPluginModuleSources for RsdoctorPluginModuleSourcesTap {
  async fn run(&self, data: &mut RsdoctorModuleSourcesPatch) -> rspack_error::Result<Option<bool>> {
    let data = std::mem::take(data);
    let bail = self
      .function
      .call_with_promise(JsRsdoctorModuleSourcesPatch::from(data))
      .await?;
    Ok(bail)
  }

  fn stage(&self) -> i32 {
    self.stage
  }
}

#[async_trait]
impl RsdoctorPluginAssets for RsdoctorPluginAssetsTap {
  async fn run(&self, data: &mut RsdoctorAssetPatch) -> rspack_error::Result<Option<bool>> {
    let data = std::mem::take(data);
    let bail = self
      .function
      .call_with_promise(JsRsdoctorAssetPatch::from(data))
      .await?;
    Ok(bail)
  }
  fn stage(&self) -> i32 {
    self.stage
  }
}
