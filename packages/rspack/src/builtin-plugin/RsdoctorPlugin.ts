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
  type JsRsdoctorVariable,
  type JsRsdoctorTimings,
  type JsRsdoctorTrial,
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
  /** @internal Return the next trial, or undefined to resume the host build. */
  onOptimizationTrial?: (
    compilation: Compilation,
    timings: JsRsdoctorTimings,
  ) => Promise<JsRsdoctorTrial | undefined>;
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
    const compiler = this;
    const onTrial = c.onOptimizationTrial;
    return {
      // User plugins run before defaults. Read the final SplitChunks options
      // when the native compiler consumes this plugin.
      get optimization() {
        if (!onTrial) return undefined;
        const options = compiler.options.optimization;
        const splitChunks = toRawSplitChunksOptions(
          options.splitChunks ?? false,
          compiler,
          true,
        );
        if (!splitChunks) {
          throw new Error('Rsdoctor optimization requires splitChunks');
        }
        return {
          splitChunks,
          mergeDuplicates: !!options.mergeDuplicateChunks,
          removeEmpty: !!options.removeEmptyChunks,
          onTrial: (timings: JsRsdoctorTimings) =>
            onTrial(compiler.__internal__get_compilation()!, timings),
        };
      },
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

const compilationHooksMap: WeakMap<Compilation, RsdoctorPluginHooks> =
  new WeakMap();

const RsdoctorPlugin = RsdoctorPluginImpl as typeof RsdoctorPluginImpl & {
  getCompilationHooks: (compilation: Compilation) => RsdoctorPluginHooks;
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
