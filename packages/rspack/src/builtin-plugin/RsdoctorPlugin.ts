import {
  BuiltinPluginName,
  type JsRsdoctorAsset,
  type JsRsdoctorAssetPatch,
  type JsRsdoctorChunk,
  type JsRsdoctorChunkAssets,
  type JsRsdoctorChunkGraph,
  type JsRsdoctorChunkModules,
  type JsRsdoctorConnectionsOnlyImport,
  type JsRsdoctorConnectionsOnlyImportConnection,
  type JsRsdoctorDependency,
  type JsRsdoctorEntrypoint,
  type JsRsdoctorEntrypointAssets,
  type JsRsdoctorExportInfo,
  type JsRsdoctorModule,
  type JsRsdoctorModuleGraph,
  type JsRsdoctorModuleGraphModule,
  type JsRsdoctorModuleIdsPatch,
  type JsRsdoctorModuleOriginalSource,
  type JsRsdoctorModuleSourcesPatch,
  type JsRsdoctorSideEffect,
  type JsRsdoctorSourcePosition,
  type JsRsdoctorSourceRange,
  type JsRsdoctorStatement,
  type JsRsdoctorTimings,
  type JsRsdoctorTrial,
  type JsRsdoctorVariable,
  type RawRsdoctorOptimization,
  type RawRsdoctorPluginOptions,
  RegisterJsTapKind,
} from '@rspack/binding';
import * as liteTapable from '@rspack/lite-tapable';
import { type Compilation, checkCompilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { CreatePartialRegisters } from '../taps/types';
import { create } from './base';
import { toRawSplitChunksOptions } from './SplitChunksPlugin';

// eslint-disable-next-line @typescript-eslint/no-namespace
export declare namespace RsdoctorPluginData {
  export type {
    JsRsdoctorAsset as RsdoctorAsset,
    JsRsdoctorChunkGraph as RsdoctorChunkGraph,
    JsRsdoctorModuleGraph as RsdoctorModuleGraph,
    JsRsdoctorChunk as RsdoctorChunk,
    JsRsdoctorModule as RsdoctorModule,
    JsRsdoctorSideEffect as RsdoctorSideEffect,
    JsRsdoctorExportInfo as RsdoctorExportInfo,
    JsRsdoctorVariable as RsdoctorVariable,
    JsRsdoctorConnectionsOnlyImport as RsdoctorConnectionsOnlyImport,
    JsRsdoctorConnectionsOnlyImportConnection as RsdoctorConnectionsOnlyImportConnection,
    JsRsdoctorDependency as RsdoctorDependency,
    JsRsdoctorEntrypoint as RsdoctorEntrypoint,
    JsRsdoctorStatement as RsdoctorStatement,
    JsRsdoctorSourceRange as RsdoctorSourceRange,
    JsRsdoctorSourcePosition as RsdoctorSourcePosition,
    JsRsdoctorModuleGraphModule as RsdoctorModuleGraphModule,
    JsRsdoctorModuleIdsPatch as RsdoctorModuleIdsPatch,
    JsRsdoctorModuleOriginalSource as RsdoctorModuleOriginalSource,
    JsRsdoctorAssetPatch as RsdoctorAssetPatch,
    JsRsdoctorChunkAssets as RsdoctorChunkAssets,
    JsRsdoctorEntrypointAssets as RsdoctorEntrypointAssets,
    JsRsdoctorChunkModules as RsdoctorChunkModules,
    JsRsdoctorModuleSourcesPatch as RsdoctorModuleSourcesPatch,
  };
}

export type RsdoctorPluginOptions = {
  moduleGraphFeatures?: boolean | ('graph' | 'ids' | 'sources')[];
  chunkGraphFeatures?: boolean | ('graph' | 'assets')[];
  sourceMapFeatures?: {
    module?: boolean;
    cheap?: boolean;
  };
  exportUsageGraph?: boolean;
};

const RsdoctorPluginImpl = create(
  BuiltinPluginName.RsdoctorPlugin,
  function (
    this: Compiler,
    c: RsdoctorPluginOptions = {
      moduleGraphFeatures: true,
      chunkGraphFeatures: true,
    },
  ): RawRsdoctorPluginOptions {
    return {
      moduleGraphFeatures: c.moduleGraphFeatures ?? true,
      chunkGraphFeatures: c.chunkGraphFeatures ?? true,
      sourceMapFeatures: c.sourceMapFeatures,
      exportUsageGraph: c.exportUsageGraph,
    };
  },
);

export type RsdoctorPluginHooks = {
  moduleGraph: liteTapable.AsyncSeriesBailHook<
    [JsRsdoctorModuleGraph],
    false | void
  >;
  chunkGraph: liteTapable.AsyncSeriesBailHook<
    [JsRsdoctorChunkGraph],
    false | void
  >;
  moduleIds: liteTapable.AsyncSeriesBailHook<
    [JsRsdoctorModuleIdsPatch],
    false | void
  >;
  moduleSources: liteTapable.AsyncSeriesBailHook<
    [JsRsdoctorModuleSourcesPatch],
    false | void
  >;
  assets: liteTapable.AsyncSeriesBailHook<[JsRsdoctorAssetPatch], false | void>;
};

const RsdoctorOptimizationPlugin = create(
  BuiltinPluginName.RsdoctorOptimizationPlugin,
  function (this: Compiler): RawRsdoctorOptimization {
    const options = this.options.optimization;
    const splitChunks = toRawSplitChunksOptions(
      options.splitChunks ?? false,
      this,
      true,
    );
    if (!splitChunks) {
      throw new Error('Rsdoctor optimization requires splitChunks');
    }
    return {
      splitChunks,
      mergeDuplicates: !!options.mergeDuplicateChunks,
      removeEmpty: !!options.removeEmptyChunks,
    };
  },
  'thisCompilation',
);

function createTrialHook() {
  return new liteTapable.AsyncSeriesBailHook<
    [Compilation, JsRsdoctorTimings],
    JsRsdoctorTrial | void
  >(['compilation', 'timings']);
}

type RsdoctorCompilerHooks = {
  /**
   * Tap during plugin application. After emit, inspect the current trial graph
   * only while the tap is active. Return the next complete set of overrides
   * (absolute paths for pure) or undefined to finish with the emitted graph.
   */
  optimizationTrial: ReturnType<typeof createTrialHook>;
};

const compilerHooksMap = new WeakMap<Compiler, RsdoctorCompilerHooks>();
const unusedTrialHook = createTrialHook();

const compilationHooksMap: WeakMap<Compilation, RsdoctorPluginHooks> =
  new WeakMap();

const RsdoctorPlugin = RsdoctorPluginImpl as typeof RsdoctorPluginImpl & {
  getCompilationHooks: (compilation: Compilation) => RsdoctorPluginHooks;
  getCompilerHooks: (compiler: Compiler) => RsdoctorCompilerHooks;
};

RsdoctorPlugin.getCompilerHooks = (compiler) => {
  let hooks = compilerHooksMap.get(compiler);
  if (!hooks) {
    const optimizationTrial = createTrialHook();
    hooks = { optimizationTrial };
    compilerHooksMap.set(compiler, hooks);
    // Read defaults after user plugins. Report-only builds never install replay.
    compiler.hooks.afterPlugins.tap('RsdoctorPlugin', () => {
      if (optimizationTrial.isUsed()) {
        new RsdoctorOptimizationPlugin().apply(compiler);
      }
    });
  }
  return hooks;
};

RsdoctorPlugin.getCompilationHooks = (compilation: Compilation) => {
  checkCompilation(compilation);

  let hooks = compilationHooksMap.get(compilation);
  if (hooks === undefined) {
    hooks = {
      moduleGraph: new liteTapable.AsyncSeriesBailHook<
        [JsRsdoctorModuleGraph],
        false | void
      >(['moduleGraph']),
      chunkGraph: new liteTapable.AsyncSeriesBailHook<
        [JsRsdoctorChunkGraph],
        false | void
      >(['chunkGraph']),
      moduleIds: new liteTapable.AsyncSeriesBailHook<
        [JsRsdoctorModuleIdsPatch],
        false | void
      >(['moduleIdsPatch']),
      moduleSources: new liteTapable.AsyncSeriesBailHook<
        [JsRsdoctorModuleSourcesPatch],
        false | void
      >(['moduleSourcesPatch']),
      assets: new liteTapable.AsyncSeriesBailHook<
        [JsRsdoctorAssetPatch],
        false | void
      >(['assetPatch']),
    };
    compilationHooksMap.set(compilation, hooks);
  }
  return hooks;
};

export const createRsdoctorPluginHooksRegisters: CreatePartialRegisters<
  `RsdoctorPlugin`
> = (getCompiler, createTap) => {
  return {
    registerRsdoctorPluginOptimizationTrialTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginOptimizationTrial,
      () =>
        compilerHooksMap.get(getCompiler())?.optimizationTrial ??
        unusedTrialHook,
      (queried) => async (timings: JsRsdoctorTimings) => {
        const next = await queried.promise(
          getCompiler().__internal__get_compilation()!,
          timings,
        );
        if (next === undefined) return;
        if (
          !next ||
          typeof next !== 'object' ||
          Array.isArray(next) ||
          Object.keys(next).some(
            (key) => key !== 'minSize' && key !== 'pure',
          ) ||
          (next.pure !== undefined &&
            (!Array.isArray(next.pure) ||
              next.pure.some((file) => typeof file !== 'string')))
        ) {
          throw new Error(
            'Expected a Rsdoctor trial with only minSize and/or pure (an array of module paths)',
          );
        }
        if (
          next.minSize !== undefined &&
          (!Number.isInteger(next.minSize) ||
            next.minSize < 0 ||
            next.minSize > 0xffffffff)
        ) {
          throw new Error(
            'Rsdoctor trial minSize must be an unsigned 32-bit integer',
          );
        }
        return next;
      },
    ),
    registerRsdoctorPluginModuleGraphTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginModuleGraph,
      function () {
        return RsdoctorPlugin.getCompilationHooks(
          getCompiler().__internal__get_compilation()!,
        ).moduleGraph;
      },
      function (queried) {
        return async function (data: JsRsdoctorModuleGraph) {
          return queried.promise(data);
        };
      },
    ),
    registerRsdoctorPluginChunkGraphTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginChunkGraph,
      function () {
        return RsdoctorPlugin.getCompilationHooks(
          getCompiler().__internal__get_compilation()!,
        ).chunkGraph;
      },
      function (queried) {
        return async function (data: JsRsdoctorChunkGraph) {
          return queried.promise(data);
        };
      },
    ),
    registerRsdoctorPluginModuleIdsTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginModuleIds,
      function () {
        return RsdoctorPlugin.getCompilationHooks(
          getCompiler().__internal__get_compilation()!,
        ).moduleIds;
      },
      function (queried) {
        return async function (data: JsRsdoctorModuleIdsPatch) {
          return queried.promise(data);
        };
      },
    ),
    registerRsdoctorPluginModuleSourcesTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginModuleSources,
      function () {
        return RsdoctorPlugin.getCompilationHooks(
          getCompiler().__internal__get_compilation()!,
        ).moduleSources;
      },
      function (queried) {
        return async function (data: JsRsdoctorModuleSourcesPatch) {
          return queried.promise(data);
        };
      },
    ),
    registerRsdoctorPluginAssetsTaps: createTap(
      RegisterJsTapKind.RsdoctorPluginAssets,
      function () {
        return RsdoctorPlugin.getCompilationHooks(
          getCompiler().__internal__get_compilation()!,
        ).assets;
      },
      function (queried) {
        return async function (data: JsRsdoctorAssetPatch) {
          return queried.promise(data);
        };
      },
    ),
  };
};

export { RsdoctorPlugin };
