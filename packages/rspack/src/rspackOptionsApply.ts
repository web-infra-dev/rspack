/**
 * The following code is modified based on
 * https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/OptionsApply.js
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/webpack/blob/main/LICENSE
 */

import type {
  Compiler,
  CssDevToolValue,
  DevToolEntry,
  DevToolValue,
  OptimizationRuntimeChunkNormalized,
  RspackOptionsNormalized,
  RspackPluginFunction,
} from '.';
import {
  APIPlugin,
  ArrayPushCallbackChunkFormatPlugin,
  AssetModulesPlugin,
  AsyncWebAssemblyModulesPlugin,
  BundlerInfoRspackPlugin,
  ChunkPrefetchPreloadPlugin,
  CircularModulesInfoPlugin,
  CommonJsChunkFormatPlugin,
  CompactHashedChunkIdsPlugin,
  CompactHashedModuleIdsPlugin,
  CssHttpExternalsRspackPlugin,
  CssModulesPlugin,
  DataUriPlugin,
  DefinePlugin,
  DeterministicChunkIdsPlugin,
  DeterministicModuleIdsPlugin,
  ElectronTargetPlugin,
  EnableChunkLoadingPlugin,
  EnableLibraryPlugin,
  EnableWasmLoadingPlugin,
  EnsureChunkConditionsPlugin,
  applyLimits,
  EvalDevToolModulePlugin,
  EvalSourceMapDevToolPlugin,
  ExternalsPlugin,
  FileUriPlugin,
  FlagDependencyExportsPlugin,
  FlagDependencyUsagePlugin,
  HashedModuleIdsPlugin,
  HttpExternalsRspackPlugin,
  HttpUriPlugin,
  InferAsyncModulesPlugin,
  ImportedByDeferModulesPlugin,
  InlineExportsPlugin,
  JavascriptModulesPlugin,
  JsonModulesPlugin,
  MangleExportsPlugin,
  MergeDuplicateChunksPlugin,
  ModuleChunkFormatPlugin,
  ModuleConcatenationPlugin,
  ModuleInfoHeaderPlugin,
  NamedChunkIdsPlugin,
  NamedModuleIdsPlugin,
  NaturalChunkIdsPlugin,
  NaturalModuleIdsPlugin,
  NodeTargetPlugin,
  NoEmitOnErrorsPlugin,
  OccurrenceChunkIdsPlugin,
  RealContentHashPlugin,
  RemoveEmptyChunksPlugin,
  RuntimeChunkPlugin,
  RuntimePlugin,
  SideEffectsFlagPlugin,
  SizeLimitsPlugin,
  SourceMapDevToolPlugin,
  SplitChunksPlugin,
  URLPlugin,
  WorkerPlugin,
} from './builtin-plugin';
import { getTargetProperties, getTargetsProperties } from './config/target';
import MemoryCachePlugin from './lib/cache/MemoryCachePlugin';
import EntryOptionPlugin from './lib/EntryOptionPlugin';
import IgnoreWarningsPlugin from './lib/IgnoreWarningsPlugin';
import { DefaultStatsFactoryPlugin } from './stats/DefaultStatsFactoryPlugin';
import { DefaultStatsPresetPlugin } from './stats/DefaultStatsPresetPlugin';
import { DefaultStatsPrinterPlugin } from './stats/DefaultStatsPrinterPlugin';
import { assertNotNill } from './util/assertNotNil';

const sourceMapAssetTests: Record<DevToolEntry['type'], RegExp> = {
  all: /^[^?]*\.(?:[cm]?js|css)(?:$|\?)/i,
  javascript: /^[^?]*\.[cm]?js(?:$|\?)/i,
  css: /^[^?]*\.css(?:$|\?)/i,
};

function isCssDevTool(value: DevToolValue): value is CssDevToolValue {
  return !value || !value.includes('eval');
}

export class RspackOptionsApply {
  process(options: RspackOptionsNormalized, compiler: Compiler) {
    if (!options.output.path) {
      throw new Error(
        'options.output.path should have a value after `applyRspackOptionsDefaults`',
      );
    }

    compiler.outputPath = options.output.path;
    compiler.name = options.name;

    if (options.output.enabledLibraryTypes?.includes('modern-module')) {
      applyLimits(
        options,
        compiler.getInfrastructureLogger('rspack.RspackOptionsApply'),
      );
    }

    if (options.externals) {
      if (!options.externalsType) {
        throw new Error(
          'options.externalsType should have a value after `applyRspackOptionsDefaults`',
        );
      }

      new ExternalsPlugin(
        options.externalsType,
        options.externals,
        false,
        getModernModuleCjsExternalType(options),
      ).apply(compiler);
    }

    if (options.externalsPresets.node) {
      new NodeTargetPlugin().apply(compiler);
      // Keep this aligned with webpack's node externals preset: CSS HTTP(S)
      // @import/url() requests are externalized during factorization. This
      // happens before HttpUriPlugin can fetch buildHttp resources, so buildHttp
      // does not bundle those CSS requests for node targets.
      new CssHttpExternalsRspackPlugin().apply(compiler);
    }
    if (options.externalsPresets.electronMain) {
      new ElectronTargetPlugin('main').apply(compiler);
    }
    if (options.externalsPresets.electronPreload) {
      new ElectronTargetPlugin('preload').apply(compiler);
    }
    if (options.externalsPresets.electronRenderer) {
      new ElectronTargetPlugin('renderer').apply(compiler);
    }
    if (
      options.externalsPresets.electron &&
      !options.externalsPresets.electronMain &&
      !options.externalsPresets.electronPreload &&
      !options.externalsPresets.electronRenderer
    ) {
      new ElectronTargetPlugin().apply(compiler);
    }
    if (options.externalsPresets.nwjs) {
      new ExternalsPlugin('node-commonjs', 'nw.gui', false).apply(compiler);
    }
    if (options.externalsPresets.web || options.externalsPresets.webAsync) {
      new HttpExternalsRspackPlugin(!!options.externalsPresets.webAsync).apply(
        compiler,
      );
    }

    new ChunkPrefetchPreloadPlugin().apply(compiler);

    if (options.output.pathinfo) {
      new ModuleInfoHeaderPlugin(options.output.pathinfo === 'verbose').apply(
        compiler,
      );
    }

    if (typeof options.output.chunkFormat === 'string') {
      switch (options.output.chunkFormat) {
        case 'array-push': {
          new ArrayPushCallbackChunkFormatPlugin().apply(compiler);
          break;
        }
        case 'commonjs': {
          new CommonJsChunkFormatPlugin().apply(compiler);
          break;
        }
        case 'module': {
          new ModuleChunkFormatPlugin().apply(compiler);
          break;
        }
        default:
          throw new Error(
            `Unsupported chunk format '${options.output.chunkFormat}'.`,
          );
      }
    }

    if (
      options.output.enabledChunkLoadingTypes &&
      options.output.enabledChunkLoadingTypes.length > 0
    ) {
      for (const type of options.output.enabledChunkLoadingTypes) {
        new EnableChunkLoadingPlugin(type).apply(compiler);
      }
    }

    if (
      options.output.enabledWasmLoadingTypes &&
      options.output.enabledWasmLoadingTypes.length > 0
    ) {
      for (const type of options.output.enabledWasmLoadingTypes) {
        new EnableWasmLoadingPlugin(type).apply(compiler);
      }
    }

    const runtimeChunk = options.optimization
      .runtimeChunk as OptimizationRuntimeChunkNormalized;
    if (runtimeChunk) {
      new RuntimeChunkPlugin(runtimeChunk).apply(compiler);
    }

    if (!options.optimization.emitOnErrors) {
      new NoEmitOnErrorsPlugin().apply(compiler);
    }

    const devtool: DevToolEntry[] = [];
    if (Array.isArray(options.devtool)) {
      let javascript: DevToolValue = false;
      let css: CssDevToolValue = false;
      for (const { type, use } of options.devtool) {
        if (type !== 'css') javascript = use;
        if (type !== 'javascript' && isCssDevTool(use)) css = use;
      }
      if (javascript === css) {
        devtool.push({ type: 'all', use: javascript });
      } else {
        devtool.push(
          { type: 'javascript', use: javascript },
          { type: 'css', use: css },
        );
      }
    } else if (typeof options.devtool === 'string') {
      devtool.push({ type: 'all', use: options.devtool });
    }

    for (const { type, use } of devtool) {
      if (!use) {
        continue;
      }

      if (use.includes('source-map')) {
        const hidden = use.includes('hidden');
        const inline = use.includes('inline');
        const evalWrapped = use.includes('eval');
        const cheap = use.includes('cheap');
        const noSources = use.includes('nosources');
        const debugIds = use.includes('debugids');

        const Plugin = evalWrapped
          ? EvalSourceMapDevToolPlugin
          : SourceMapDevToolPlugin;

        new Plugin({
          ...(evalWrapped
            ? {}
            : {
                test: Array.isArray(options.devtool)
                  ? sourceMapAssetTests[type]
                  : /\.((c|m)?js|css)($|\?)/i,
                filename: inline ? null : options.output.sourceMapFilename,
                fallbackModuleFilenameTemplate:
                  options.output.devtoolFallbackModuleFilenameTemplate,
                append: hidden ? false : undefined,
              }),
          moduleFilenameTemplate: options.output.devtoolModuleFilenameTemplate,
          module: !cheap || use.includes('module'),
          columns: !cheap,
          noSources,
          namespace: options.output.devtoolNamespace,
          debugIds,
        }).apply(compiler);
      } else if (use.includes('eval')) {
        new EvalDevToolModulePlugin({
          moduleFilenameTemplate: options.output.devtoolModuleFilenameTemplate,
          namespace: options.output.devtoolNamespace,
        }).apply(compiler);
      }
    }

    new JavascriptModulesPlugin().apply(compiler);
    new URLPlugin().apply(compiler);
    new JsonModulesPlugin().apply(compiler);
    new AssetModulesPlugin().apply(compiler);
    if (options.experiments.asyncWebAssembly) {
      new AsyncWebAssemblyModulesPlugin().apply(compiler);
    }
    new CssModulesPlugin().apply(compiler);
    new EntryOptionPlugin().apply(compiler);
    assertNotNill(options.context);
    compiler.hooks.entryOption.call(options.context, options.entry);

    new RuntimePlugin().apply(compiler);

    if (options.output.bundlerInfo) {
      new BundlerInfoRspackPlugin(options.output.bundlerInfo).apply(compiler);
    }

    new InferAsyncModulesPlugin().apply(compiler);
    if (options.experiments.deferImport) {
      new ImportedByDeferModulesPlugin().apply(compiler);
    }
    new APIPlugin().apply(compiler);

    new DataUriPlugin().apply(compiler);
    new FileUriPlugin().apply(compiler);

    if (options.experiments.buildHttp) {
      new HttpUriPlugin(options.experiments.buildHttp).apply(compiler);
    }

    new EnsureChunkConditionsPlugin().apply(compiler);
    if (options.optimization.mergeDuplicateChunks) {
      new MergeDuplicateChunksPlugin().apply(compiler);
    }

    if (options.optimization.sideEffects) {
      new SideEffectsFlagPlugin(
        options.experiments.pureFunctions &&
          options.optimization.sideEffects === true,
      ).apply(compiler);
    }
    if (options.optimization.providedExports) {
      new FlagDependencyExportsPlugin().apply(compiler);
    }
    if (options.mode === 'production') {
      new CircularModulesInfoPlugin().apply(compiler);
    }
    if (options.optimization.usedExports) {
      new FlagDependencyUsagePlugin(
        options.optimization.usedExports === 'global',
      ).apply(compiler);
    }
    if (options.optimization.concatenateModules) {
      new ModuleConcatenationPlugin().apply(compiler);
    }
    if (options.optimization.inlineExports) {
      new InlineExportsPlugin().apply(compiler);
    }
    if (options.optimization.mangleExports) {
      new MangleExportsPlugin(
        options.optimization.mangleExports !== 'size',
      ).apply(compiler);
    }

    // Plugins can still change defaultSizeTypes in afterEnvironment.
    const { splitChunks } = options.optimization;
    if (splitChunks && splitChunks.minSize === undefined) {
      const minSize =
        options.mode === 'production' || !options.mode ? 20000 : 10000;
      splitChunks.minSize = Object.fromEntries(
        (splitChunks.defaultSizeTypes ?? ['javascript', 'unknown']).map(
          (type) => [
            type,
            // TODO: Remove the 'css/mini-extract' check once CssExtractRspackPlugin is retired.
            type === 'css' || type === 'css/mini-extract' ? 0 : minSize,
          ],
        ),
      );
    }

    let enableLibSplitChunks = false;
    if (
      options.output.enabledLibraryTypes &&
      options.output.enabledLibraryTypes.length > 0
    ) {
      const hasModernModule =
        options.output.enabledLibraryTypes.includes('modern-module');
      const hasNonModernModule = options.output.enabledLibraryTypes.some(
        (t) => t !== 'modern-module',
      );

      if (options.output.library?.preserveModules && !hasModernModule) {
        const logger = compiler.getInfrastructureLogger(
          'rspack.RspackOptionsApply',
        );
        logger.warn(
          '`preserveModules` only works for `modern-module` library type and will be ignored for other library types.',
        );
      }

      if (hasModernModule && hasNonModernModule) {
        const logger = compiler.getInfrastructureLogger(
          'rspack.RspackOptionsApply',
        );
        logger.warn(
          '`modern-module` is used together with other library types. ESM format has impact on chunkLoading and chunkFormat, which may not be compatible with other library types.',
        );
      }

      for (const type of options.output.enabledLibraryTypes) {
        if (type === 'modern-module') {
          enableLibSplitChunks = true;
        }
        new EnableLibraryPlugin(type).apply(compiler);
      }
    }

    if (!enableLibSplitChunks && splitChunks) {
      new SplitChunksPlugin(splitChunks).apply(compiler);
    }
    if (options.optimization.removeEmptyChunks) {
      new RemoveEmptyChunksPlugin().apply(compiler);
    }
    if (options.optimization.realContentHash) {
      new RealContentHashPlugin().apply(compiler);
    }
    const moduleIds = options.optimization.moduleIds;
    if (moduleIds) {
      switch (moduleIds) {
        case 'named': {
          new NamedModuleIdsPlugin().apply(compiler);
          break;
        }
        case 'natural': {
          new NaturalModuleIdsPlugin().apply(compiler);
          break;
        }
        case 'deterministic': {
          new DeterministicModuleIdsPlugin().apply(compiler);
          break;
        }
        case 'compact-hashed':
        case 'compat-hashed': {
          new CompactHashedModuleIdsPlugin().apply(compiler);
          break;
        }
        case 'hashed': {
          new HashedModuleIdsPlugin().apply(compiler);
          break;
        }
        default:
          throw new Error(`moduleIds: ${moduleIds} is not implemented`);
      }
    }
    const chunkIds = options.optimization.chunkIds;
    if (chunkIds) {
      switch (chunkIds) {
        case 'natural': {
          new NaturalChunkIdsPlugin().apply(compiler);
          break;
        }
        case 'named': {
          new NamedChunkIdsPlugin().apply(compiler);
          break;
        }
        case 'deterministic': {
          new DeterministicChunkIdsPlugin().apply(compiler);
          break;
        }
        case 'compact-hashed':
        case 'compat-hashed': {
          new CompactHashedChunkIdsPlugin().apply(compiler);
          break;
        }
        case 'size': {
          new OccurrenceChunkIdsPlugin({
            prioritiseInitial: true,
          }).apply(compiler);
          break;
        }
        case 'total-size': {
          new OccurrenceChunkIdsPlugin({
            prioritiseInitial: false,
          }).apply(compiler);
          break;
        }
        default:
          throw new Error(`chunkIds: ${chunkIds} is not implemented`);
      }
    }
    if (options.optimization.nodeEnv) {
      new DefinePlugin({
        'process.env.NODE_ENV': JSON.stringify(options.optimization.nodeEnv),
      }).apply(compiler);
    }
    const { minimize, minimizer } = options.optimization;
    if (minimize && minimizer) {
      for (const item of minimizer) {
        if (typeof item === 'function') {
          (item as RspackPluginFunction).call(compiler, compiler);
        } else if (item !== '...' && item) {
          item.apply(compiler);
        }
      }
    }

    if (options.performance) {
      new SizeLimitsPlugin(options.performance).apply(compiler);
    }

    if (options.cache) {
      new MemoryCachePlugin().apply(compiler);
    }

    new WorkerPlugin(
      options.output.workerChunkLoading!,
      options.output.workerWasmLoading!,
      options.output.module!,
      options.output.workerPublicPath!,
    ).apply(compiler);

    new DefaultStatsFactoryPlugin().apply(compiler);
    new DefaultStatsPresetPlugin().apply(compiler);
    new DefaultStatsPrinterPlugin().apply(compiler);

    if (options.ignoreWarnings && options.ignoreWarnings.length > 0) {
      new IgnoreWarningsPlugin(options.ignoreWarnings).apply(compiler);
    }

    compiler.hooks.afterPlugins.call(compiler);
    if (!compiler.inputFileSystem) {
      throw new Error('No input filesystem provided');
    }

    compiler.hooks.afterResolvers.call(compiler);
  }
}

function getModernModuleCjsExternalType(
  options: RspackOptionsNormalized,
): 'commonjs' | 'node-commonjs' {
  const { context, target } = options;
  assertNotNill(context);

  if (target == null || target === false) {
    return 'commonjs';
  }

  const targetProperties =
    typeof target === 'string'
      ? getTargetProperties(target, context)
      : getTargetsProperties(target, context);

  return targetProperties.nodeBuiltins ? 'node-commonjs' : 'commonjs';
}
