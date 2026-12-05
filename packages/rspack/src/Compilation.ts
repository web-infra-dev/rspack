/**
 * The following code is modified based on
 * https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/Compilation.js
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/webpack/blob/main/LICENSE
 */

import type {
  AssetInfo,
  ChunkGroup,
  Dependency,
  ExternalObject,
  JsAsset,
  JsCompilation,
  JsPathData,
  JsSource,
  JsSourceFromJs,
} from '@rspack/binding';
import binding from '@rspack/binding';

export type { AssetInfo } from '@rspack/binding';

import * as liteTapable from '@rspack/lite-tapable';
import type { Source } from 'webpack-sources';
import type { EntryOptions, EntryPlugin } from './builtin-plugin';
import './Chunk';
import type { Chunk } from './Chunk';
import type { ChunkGraph } from './ChunkGraph';
import type { Compiler } from './Compiler';
import type { ContextModuleFactory } from './ContextModuleFactory';
import type {
  Falsy,
  Filename,
  OutputNormalized,
  RspackOptionsNormalized,
  RspackPluginInstance,
  StatsOptions,
  StatsValue,
} from './config';
import type { Entrypoint } from './Entrypoint';
import { cutOffLoaderExecution } from './ErrorHelpers';
import WebpackError from './lib/WebpackError';
import { Logger, LogType } from './logging/Logger';
import type { Module } from './Module';
import ModuleGraph from './ModuleGraph';
import type { NormalModuleFactory } from './NormalModuleFactory';
import type { ResolverFactory } from './ResolverFactory';
import type { RspackError } from './RspackError';
import { RuntimeModule } from './RuntimeModule';
import { RuntimeTemplate } from './RuntimeTemplate';
import {
  Stats,
  type StatsAsset,
  type StatsError,
  type StatsModule,
} from './Stats';
import { StatsFactory } from './stats/StatsFactory';
import { StatsPrinter } from './stats/StatsPrinter';
import { AsyncTask } from './util/AsyncTask';
import { createReadonlyMap } from './util/createReadonlyMap';
import { createModules } from './Modules';
import type { InputFileSystem } from './util/fs';
import type Hash from './util/hash';
import { SourceAdapter } from './util/source';
// patch Chunks
import './Chunks';
// patch ChunkGraph
import './ChunkGraph';
// patch CodeGenerationResults
import './CodeGenerationResults';
import { createDiagnosticArray } from './Diagnostics';
import {
  createFileSystemDependencies,
  type FileSystemDependencies,
} from './FileSystemDependencies';
import type { CodeGenerationResult } from './taps/compilation';
import { COMPILATION_HOOKS_MAP_SYMBOL } from './util/symbols';

export type Assets = Record<string, Source>;
export interface Asset {
  name: string;
  source: Source;
  info: AssetInfo;
}

export type PathData = {
  filename?: string;
  hash?: string;
  contentHash?: string;
  runtime?: string;
  url?: string;
  id?: string | number;
  chunk?: Chunk | ChunkPathData;
  contentHashType?: string;
};

export type ChunkPathData = {
  id?: string | number;
  name?: string;
  hash?: string;
  contentHash?: Record<string, string> | string;
};

function normalizePathData(data: PathData = {}): JsPathData {
  const pathData: JsPathData = {
    filename: data.filename,
    hash: data.hash,
    contentHash: data.contentHash,
    runtime: data.runtime,
    url: data.url,
  };

  if (data.id !== undefined) {
    pathData.id = String(data.id);
  }

  const chunk = data.chunk;
  if (chunk) {
    pathData.chunk = chunk;
  }

  if (chunk && pathData.contentHash === undefined) {
    const contentHash = chunk.contentHash;
    if (typeof contentHash === 'string') {
      pathData.contentHash = contentHash;
    } else if (
      data.contentHashType &&
      contentHash &&
      typeof contentHash === 'object'
    ) {
      pathData.contentHash = contentHash[data.contentHashType];
    }
  }

  return pathData;
}

export interface LogEntry {
  type: string;
  args: any[];
  time?: number;
  trace?: string[];
}

const logEntryTraceDescriptor = Object.getOwnPropertyDescriptor(
  {
    get trace() {
      return cutOffLoaderExecution(new Error('Trace').stack!)
        .split('\n')
        .slice(3);
    },
  },
  'trace',
)!;

const logEntryNoTraceDescriptor = Object.getOwnPropertyDescriptor(
  {
    get trace() {
      return undefined;
    },
  },
  'trace',
)!;

export interface CompilationParams {
  normalModuleFactory: NormalModuleFactory;
  contextModuleFactory: ContextModuleFactory;
}

export interface KnownCreateStatsOptionsContext {
  forToString?: boolean;
}

export interface ExecuteModuleArgument {
  codeGenerationResult: CodeGenerationResult;
  moduleObject: {
    id: string;
    exports: any;
    loaded: boolean;
    error?: Error;
  };
}

export interface ExecuteModuleContext {
  [key: string]: (id: string) => any;
}

export interface KnownNormalizedStatsOptions {
  context: string;
  // requestShortener: RequestShortener;
  chunksSort: string;
  modulesSort: string;
  chunkModulesSort: string;
  nestedModulesSort: string;
  assetsSort: string;
  ids: boolean;
  cachedAssets: boolean;
  groupAssetsByEmitStatus: boolean;
  groupAssetsByPath: boolean;
  groupAssetsByExtension: boolean;
  assetsSpace: number;
  excludeAssets: ((value: string, asset: StatsAsset) => boolean)[];
  excludeModules: ((
    name: string,
    module: StatsModule,
    type: 'module' | 'chunk' | 'root-of-chunk' | 'nested',
  ) => boolean)[];
  warningsFilter: ((warning: StatsError, textValue: string) => boolean)[];
  cachedModules: boolean;
  orphanModules: boolean;
  dependentModules: boolean;
  runtimeModules: boolean;
  groupModulesByCacheStatus: boolean;
  groupModulesByLayer: boolean;
  groupModulesByAttributes: boolean;
  groupModulesByPath: boolean;
  groupModulesByExtension: boolean;
  groupModulesByType: boolean;
  entrypoints: boolean | 'auto';
  chunkGroups: boolean;
  chunkGroupAuxiliary: boolean;
  chunkGroupChildren: boolean;
  chunkGroupMaxAssets: number;
  modulesSpace: number;
  chunkModulesSpace: number;
  nestedModulesSpace: number;
  logging: false | 'none' | 'error' | 'warn' | 'info' | 'log' | 'verbose';
  loggingDebug: ((value: string) => boolean)[];
  loggingTrace: boolean;
  chunkModules: boolean;
  chunkRelations: boolean;
  reasons: boolean;
  moduleAssets: boolean;
  nestedModules: boolean;
  source: boolean;
  usedExports: boolean;
  providedExports: boolean;
  optimizationBailout: boolean;
  depth: boolean;
  assets: boolean;
  cacheInfo: boolean;
  chunks: boolean;
  errors: boolean;
  errorsCount: boolean;
  hash: boolean;
  modules: boolean;
  warnings: boolean;
  warningsCount: boolean;
}

export type CreateStatsOptionsContext = KnownCreateStatsOptionsContext &
  Record<string, any>;

export type NormalizedStatsOptions = KnownNormalizedStatsOptions &
  Omit<StatsOptions, keyof KnownNormalizedStatsOptions> &
  Record<string, any>;

export const checkCompilation = (compilation: Compilation) => {
  if (!(compilation instanceof Compilation)) {
    throw new TypeError(
      `The 'compilation' argument must be an instance of Compilation. This usually occurs when multiple versions of "@rspack/core" are used, or when the code in "@rspack/core" is executed multiple times.`,
    );
  }
};

export const getOrCreateCompilationHooks = <T>(
  compilation: Compilation,
  key: object,
  createHooks: () => T,
): T => {
  const compilationHooksMap = compilation[COMPILATION_HOOKS_MAP_SYMBOL];
  let hooks = compilationHooksMap.get(key) as T | undefined;
  if (hooks === undefined) {
    hooks = createHooks();
    compilationHooksMap.set(key, hooks);
  }
  return hooks;
};

/**
 * Note: This is not a webpack public API, maybe removed in future.
 *
 * @internal
 */
export type CompilationId = number;

const compilationByBinding = new WeakMap<JsCompilation, Compilation>();

export class Compilation {
  #inner: JsCompilation;
  #shutdown: boolean;
  #errors?: RspackError[];
  #warnings?: RspackError[];
  #chunks?: ReadonlySet<Chunk>;
  #modules?: ReadonlySet<Module>;
  #assetsProxy?: Assets;

  hooks: Readonly<{
    processAssets: liteTapable.AsyncSeriesHook<Assets>;
    afterProcessAssets: liteTapable.SyncHook<Assets>;
    childCompiler: liteTapable.SyncHook<[Compiler, string, number]>;
    log: liteTapable.SyncBailHook<[string, LogEntry], true>;
    additionalAssets: any;
    optimizeModules: liteTapable.SyncBailHook<Iterable<Module>, void>;
    afterOptimizeModules: liteTapable.SyncHook<Iterable<Module>>;
    optimizeTree: liteTapable.AsyncSeriesHook<
      [Iterable<Chunk>, Iterable<Module>]
    >;
    optimizeChunkModules: liteTapable.AsyncSeriesBailHook<
      [Iterable<Chunk>, Iterable<Module>],
      void
    >;
    beforeModuleIds: liteTapable.SyncHook<[Iterable<Module>]>;
    finishModules: liteTapable.AsyncSeriesHook<[Iterable<Module>], void>;
    chunkHash: liteTapable.SyncHook<[Chunk, Hash]>;
    chunkAsset: liteTapable.SyncHook<[Chunk, string]>;
    processWarnings: liteTapable.SyncWaterfallHook<[WebpackError[]]>;
    succeedModule: liteTapable.SyncHook<[Module]>;
    stillValidModule: liteTapable.SyncHook<[Module]>;

    statsPreset: liteTapable.HookMap<
      liteTapable.SyncHook<[Partial<StatsOptions>, CreateStatsOptionsContext]>
    >;
    statsNormalize: liteTapable.SyncHook<
      [Partial<StatsOptions>, CreateStatsOptionsContext]
    >;
    statsFactory: liteTapable.SyncHook<[StatsFactory, StatsOptions]>;
    statsPrinter: liteTapable.SyncHook<[StatsPrinter, StatsOptions]>;

    buildModule: liteTapable.SyncHook<[Module]>;
    executeModule: liteTapable.SyncHook<
      [ExecuteModuleArgument, ExecuteModuleContext]
    >;
    additionalTreeRuntimeRequirements: liteTapable.SyncHook<
      [Chunk, Set<string>]
    >;
    runtimeRequirementInTree: liteTapable.HookMap<
      liteTapable.SyncBailHook<[Chunk, Set<string>], void>
    >;
    runtimeModule: liteTapable.SyncHook<[RuntimeModule, Chunk]>;
    seal: liteTapable.SyncHook<[]>;
    afterSeal: liteTapable.AsyncSeriesHook<[], void>;
    needAdditionalPass: liteTapable.SyncBailHook<[], boolean | void>;
  }>;
  name?: string;
  startTime?: number;
  endTime?: number;
  compiler: Compiler;
  resolverFactory: ResolverFactory;

  inputFileSystem: InputFileSystem | null;
  options: RspackOptionsNormalized;
  outputOptions: OutputNormalized;
  runtimeTemplate: RuntimeTemplate;
  logging: Map<string, LogEntry[]>;
  childrenCounters: Record<string, number>;
  children: Compilation[];
  chunkGraph: ChunkGraph;
  moduleGraph: ModuleGraph;
  fileSystemInfo = {
    createSnapshot() {
      // fake implement to support html-webpack-plugin
      return null;
    },
  };
  needAdditionalPass: boolean;

  #fileSystemDependencies: Pick<
    JsCompilation,
    | 'fileDependencies'
    | 'contextDependencies'
    | 'missingDependencies'
    | 'buildDependencies'
  >;

  #addIncludeDispatcher: AddEntryItemDispatcher;
  #addEntryDispatcher: AddEntryItemDispatcher;

  [COMPILATION_HOOKS_MAP_SYMBOL]: WeakMap<object, unknown>;

  constructor(compiler: Compiler, inner: JsCompilation) {
    this.#inner = inner;
    compilationByBinding.set(inner, this);
    // Share the binding's string cache between collection reads and watch deltas.
    const fileSystemDependencies = (this.#fileSystemDependencies = {
      fileDependencies: inner.fileDependencies,
      contextDependencies: inner.contextDependencies,
      missingDependencies: inner.missingDependencies,
      buildDependencies: inner.buildDependencies,
    });
    this.fileDependencies = createFileSystemDependencies(
      fileSystemDependencies.fileDependencies,
    );
    this.contextDependencies = createFileSystemDependencies(
      fileSystemDependencies.contextDependencies,
    );
    this.missingDependencies = createFileSystemDependencies(
      fileSystemDependencies.missingDependencies,
    );
    this.buildDependencies = createFileSystemDependencies(
      fileSystemDependencies.buildDependencies,
    );
    this.#shutdown = false;

    const processAssetsHook = new liteTapable.AsyncSeriesHook<Assets>([
      'assets',
    ]);
    const createProcessAssetsHook = <T>(
      name: string,
      stage: number,
      getArgs: () => liteTapable.AsArray<T>,
    ) => {
      const errorMessage = (
        reason: string,
      ) => `Can't automatically convert plugin using Compilation.hooks.${name} to Compilation.hooks.processAssets because ${reason}.
BREAKING CHANGE: Asset processing hooks in Compilation has been merged into a single Compilation.hooks.processAssets hook.`;
      const getOptions = (options: liteTapable.Options) => {
        const isString = typeof options === 'string';
        if (!isString && options.stage) {
          throw new Error(errorMessage("it's using the 'stage' option"));
        }
        return {
          ...(isString ? { name: options } : options),
          stage: stage,
        };
      };
      return Object.freeze({
        name,
        intercept() {
          throw new Error(errorMessage("it's using 'intercept'"));
        },
        tap: (options: liteTapable.Options, fn: liteTapable.Fn<T, void>) => {
          processAssetsHook.tap(getOptions(options), () => fn(...getArgs()));
        },
        tapAsync: (
          options: liteTapable.Options,
          fn: liteTapable.FnAsync<T, void>,
        ) => {
          processAssetsHook.tapAsync(getOptions(options), (_assets, callback) =>
            (fn as any)(...getArgs(), callback),
          );
        },
        tapPromise: (
          options: liteTapable.Options,
          fn: liteTapable.FnPromise<T, void>,
        ) => {
          processAssetsHook.tapPromise(getOptions(options), () =>
            fn(...getArgs()),
          );
        },
        _fakeHook: true,
      });
    };
    this.hooks = {
      processAssets: processAssetsHook,
      afterProcessAssets: new liteTapable.SyncHook(['assets']),
      /** @deprecated */
      additionalAssets: createProcessAssetsHook(
        'additionalAssets',
        Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
        () => [],
      ),
      childCompiler: new liteTapable.SyncHook([
        'childCompiler',
        'compilerName',
        'compilerIndex',
      ]),
      log: new liteTapable.SyncBailHook(['origin', 'logEntry']),
      optimizeModules: new liteTapable.SyncBailHook(['modules']),
      afterOptimizeModules: new liteTapable.SyncBailHook(['modules']),
      optimizeTree: new liteTapable.AsyncSeriesHook(['chunks', 'modules']),
      optimizeChunkModules: new liteTapable.AsyncSeriesBailHook([
        'chunks',
        'modules',
      ]),
      beforeModuleIds: new liteTapable.SyncHook(['modules']),
      finishModules: new liteTapable.AsyncSeriesHook(['modules']),
      chunkHash: new liteTapable.SyncHook(['chunk', 'hash']),
      chunkAsset: new liteTapable.SyncHook(['chunk', 'filename']),
      processWarnings: new liteTapable.SyncWaterfallHook(['warnings']),
      succeedModule: new liteTapable.SyncHook(['module']),
      stillValidModule: new liteTapable.SyncHook(['module']),

      statsPreset: new liteTapable.HookMap(
        () => new liteTapable.SyncHook(['options', 'context']),
      ),
      statsNormalize: new liteTapable.SyncHook(['options', 'context']),
      statsFactory: new liteTapable.SyncHook(['statsFactory', 'options']),
      statsPrinter: new liteTapable.SyncHook(['statsPrinter', 'options']),

      buildModule: new liteTapable.SyncHook(['module']),
      executeModule: new liteTapable.SyncHook(['options', 'context']),
      additionalTreeRuntimeRequirements: new liteTapable.SyncHook([
        'chunk',
        'runtimeRequirements',
      ]),
      runtimeRequirementInTree: new liteTapable.HookMap(
        () => new liteTapable.SyncBailHook(['chunk', 'runtimeRequirements']),
      ),
      runtimeModule: new liteTapable.SyncHook(['module', 'chunk']),
      seal: new liteTapable.SyncHook([]),
      afterSeal: new liteTapable.AsyncSeriesHook([]),
      needAdditionalPass: new liteTapable.SyncBailHook([]),
    };

    // Wrap hooks with a Proxy to provide helpful error messages when
    // webpack plugins try to access hooks that don't exist in rspack
    const availableHooks = Object.keys(this.hooks);
    this.hooks = new Proxy(this.hooks, {
      get(target, prop, receiver) {
        const value = Reflect.get(target, prop, receiver);
        if (value === undefined && typeof prop === 'string') {
          const hooksList = availableHooks.join(', ');
          throw new Error(
            `Compilation.hooks.${prop} is not supported in rspack. ` +
              `This typically happens when using webpack plugins that rely on webpack-specific hooks. ` +
              `Consider using an rspack-compatible alternative or removing the incompatible plugin.\n\n` +
              `Available compilation hooks: ${hooksList}`,
          );
        }
        return value;
      },
    });

    this.compiler = compiler;
    this.resolverFactory = compiler.resolverFactory;
    this.inputFileSystem = compiler.inputFileSystem;
    this.options = compiler.options;
    this.outputOptions = compiler.options.output;
    this.runtimeTemplate = new RuntimeTemplate(this, this.outputOptions);
    this.logging = new Map();
    this.childrenCounters = {};
    this.children = [];
    this.needAdditionalPass = false;

    this.chunkGraph = inner.chunkGraph;
    this.moduleGraph = ModuleGraph.__from_binding(inner.moduleGraph);

    this.#addIncludeDispatcher = new AddEntryItemDispatcher(
      inner.addInclude.bind(inner),
    );
    this.#addEntryDispatcher = new AddEntryItemDispatcher(
      inner.addEntry.bind(inner),
    );
    this[COMPILATION_HOOKS_MAP_SYMBOL] = new WeakMap();
  }

  get hash(): Readonly<string | null> {
    return this.#inner.hash;
  }

  get fullHash(): Readonly<string | null> {
    return this.#inner.hash;
  }

  /**
   * Get a map of all assets.
   */
  get assets(): Record<string, Source> {
    if (!this.#assetsProxy) {
      this.#assetsProxy = this.#createAssetsProxy();
    }
    return this.#assetsProxy;
  }

  /**
   * Get a map of all entrypoints.
   */
  get entrypoints(): ReadonlyMap<string, Entrypoint> {
    const entrypoints = new Map<string, Entrypoint>();
    const rawEntryPoints = this.#inner.entrypoints;
    for (let i = 0; i < rawEntryPoints.length; i++) {
      const entrypoint = rawEntryPoints[i];
      entrypoints.set(entrypoint.name!, entrypoint);
    }
    return entrypoints;
  }

  get chunkGroups(): readonly ChunkGroup[] {
    return this.#inner.chunkGroups;
  }

  /**
   * Get the named chunk groups.
   *
   * Note: This is a proxy for webpack internal API, only method `get`, `keys`, `values` and `entries` are supported now.
   */
  get namedChunkGroups() {
    return createReadonlyMap<ChunkGroup>({
      keys: (): ReturnType<string[]['values']> => {
        const names = this.#inner.getNamedChunkGroupKeys();
        return names[Symbol.iterator]();
      },
      get: (property: unknown) => {
        if (typeof property === 'string') {
          return this.#inner.getNamedChunkGroup(property);
        }
      },
    });
  }

  get modules(): ReadonlySet<Module> {
    if (!this.#modules) {
      this.#modules = createModules(this.#inner.modules);
    }
    return this.#modules;
  }

  get builtModules(): ReadonlySet<Module> {
    return new Set(this.#inner.builtModules);
  }

  get chunks(): ReadonlySet<Chunk> {
    if (!this.#chunks) {
      this.#chunks = this.#inner.chunks;
    }
    return this.#chunks;
  }

  /**
   * Get the named chunks.
   *
   * Note: This is a proxy for webpack internal API, only method `get`, `keys`, `values` and `entries` are supported now.
   */
  get namedChunks() {
    return createReadonlyMap<Chunk>({
      keys: (): ReturnType<string[]['values']> => {
        const names = this.#inner.getNamedChunkKeys();
        return names[Symbol.iterator]();
      },
      get: (property: unknown) => {
        if (typeof property === 'string') {
          return this.#inner.getNamedChunk(property);
        }
      },
    });
  }

  get entries(): Map<string, EntryData> {
    return new Entries(this.#inner.entries);
  }

  get codeGenerationResults(): binding.CodeGenerationResults {
    return this.#inner.codeGenerationResults;
  }

  #createAssetsProxy() {
    return new Proxy(
      {},
      {
        get: (_, property) => {
          if (typeof property === 'string') {
            return this.__internal__getAssetSource(property);
          }
        },
        set: (_, p, newValue) => {
          if (typeof p === 'string') {
            this.__internal__setAssetSource(p, newValue);
            return true;
          }
          return false;
        },
        deleteProperty: (_, p) => {
          if (typeof p === 'string') {
            this.__internal__deleteAssetSource(p);
            return true;
          }
          return false;
        },
        has: (_, property) => {
          if (typeof property === 'string') {
            return this.__internal__hasAsset(property);
          }
          return false;
        },
        ownKeys: (_) => {
          return this.__internal__getAssetFilenames();
        },
        getOwnPropertyDescriptor() {
          // To work with `Object.keys`, you should mark the property as enumerable.
          // See: https://262.ecma-international.org/7.0/#sec-enumerableownnames
          return {
            enumerable: true,
            configurable: true,
          };
        },
      },
    );
  }

  getCache(name: string) {
    return this.compiler.getCache(name);
  }

  createStatsOptions(
    statsValue: StatsValue | undefined,
    context: CreateStatsOptionsContext = {},
  ): NormalizedStatsOptions {
    let optionsOrPreset = statsValue;
    if (typeof optionsOrPreset === 'boolean') {
      optionsOrPreset = {
        preset: optionsOrPreset === false ? 'none' : 'normal',
      };
    } else if (typeof optionsOrPreset === 'string') {
      optionsOrPreset = { preset: optionsOrPreset };
    }
    if (typeof optionsOrPreset === 'object' && optionsOrPreset !== null) {
      // We use this method of shallow cloning this object to include
      // properties in the prototype chain
      const options: Partial<NormalizedStatsOptions> = {};
      for (const key in optionsOrPreset) {
        options[key] = optionsOrPreset[key as keyof StatsValue];
      }
      if (options.preset !== undefined) {
        this.hooks.statsPreset.for(options.preset).call(options, context);
      }
      this.hooks.statsNormalize.call(options, context);
      return options as NormalizedStatsOptions;
    }
    const options: Partial<NormalizedStatsOptions> = {};
    this.hooks.statsNormalize.call(options, context);
    return options as NormalizedStatsOptions;
  }

  createStatsFactory(options: StatsOptions) {
    const statsFactory = new StatsFactory();
    this.hooks.statsFactory.call(statsFactory, options);
    return statsFactory;
  }

  createStatsPrinter(options: StatsOptions) {
    const statsPrinter = new StatsPrinter();
    this.hooks.statsPrinter.call(statsPrinter, options);
    return statsPrinter;
  }

  /**
   * Update an existing asset. Trying to update an asset that doesn't exist will throw an error.
   */
  updateAsset(
    filename: string,
    newSourceOrFunction: Source | ((source: Source) => Source),
    assetInfoUpdateOrFunction?:
      AssetInfo | ((assetInfo: AssetInfo) => AssetInfo | undefined),
  ) {
    let compatNewSourceOrFunction:
      JsSourceFromJs | ((source: JsSource) => JsSourceFromJs);

    if (typeof newSourceOrFunction === 'function') {
      compatNewSourceOrFunction = function newSourceFunction(source: JsSource) {
        return SourceAdapter.toBinding(
          newSourceOrFunction(SourceAdapter.fromBinding(source)),
        );
      };
    } else {
      compatNewSourceOrFunction = SourceAdapter.toBinding(newSourceOrFunction);
    }

    this.#inner.updateAsset(
      filename,
      compatNewSourceOrFunction,
      assetInfoUpdateOrFunction,
    );
  }

  /**
   * Emit an not existing asset. Trying to emit an asset that already exists will throw an error.
   *
   * @param file - file name
   * @param source - asset source
   * @param assetInfo - extra asset information
   */
  emitAsset(filename: string, source: Source, assetInfo?: AssetInfo) {
    this.#inner.emitAsset(filename, SourceAdapter.toBinding(source), assetInfo);
  }

  deleteAsset(filename: string) {
    this.#inner.deleteAsset(filename);
  }

  renameAsset(filename: string, newFilename: string) {
    this.#inner.renameAsset(filename, newFilename);
  }

  /**
   * Get an array of Asset
   */
  getAssets(): readonly Asset[] {
    const assets = this.#inner.getAssets();

    return assets.map((asset) => this.#createAsset(asset));
  }

  getAsset(name: string): Readonly<Asset> | undefined {
    const asset = this.#inner.getAsset(name);
    if (!asset) {
      return;
    }
    return this.#createAsset(asset);
  }

  #createAsset(asset: JsAsset): Asset {
    Object.defineProperty(asset, 'source', {
      get: () => this.__internal__getAssetSource(asset.name),
    });
    return asset as unknown as Asset;
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__pushRspackDiagnostic(diagnostic: binding.JsRspackDiagnostic) {
    this.#inner.pushDiagnostic(diagnostic);
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__pushDiagnostic(diagnostic: ExternalObject<'Diagnostic'>) {
    this.#inner.pushNativeDiagnostic(diagnostic);
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__pushDiagnostics(diagnostics: ExternalObject<'Diagnostic[]'>) {
    this.#inner.pushNativeDiagnostics(diagnostics);
  }

  get errors(): RspackError[] {
    if (!this.#errors) {
      this.#errors = createDiagnosticArray(this.#inner.errors);
    }
    return this.#errors;
  }

  set errors(errors: RspackError[]) {
    if (!this.#errors) {
      this.#errors = createDiagnosticArray(this.#inner.errors);
    }
    this.#errors.splice(0, this.#errors.length, ...errors);
  }

  get warnings(): RspackError[] {
    if (!this.#warnings) {
      this.#warnings = createDiagnosticArray(this.#inner.warnings);
    }
    return this.#warnings;
  }

  set warnings(warnings: RspackError[]) {
    if (!this.#warnings) {
      this.#warnings = createDiagnosticArray(this.#inner.warnings);
    }
    this.#warnings.splice(0, this.#warnings.length, ...warnings);
  }

  getPath(filename: Filename, data: PathData = {}) {
    if (!data.hash) {
      data = {
        hash: this.hash ?? undefined,
        ...data,
      };
    }
    return this.getAssetPath(filename, data);
  }

  getPathWithInfo(filename: Filename, data: PathData = {}) {
    if (!data.hash) {
      data = {
        hash: this.hash ?? undefined,
        ...data,
      };
    }
    return this.getAssetPathWithInfo(filename, data);
  }

  getAssetPath(filename: Filename, data: PathData = {}) {
    const template = typeof filename === 'function' ? filename(data) : filename;
    const pathData = normalizePathData(data);
    return this.#inner.getAssetPath(template, pathData);
  }

  getAssetPathWithInfo(filename: Filename, data: PathData = {}) {
    const info: AssetInfo = {};
    const template =
      typeof filename === 'function' ? filename(data, info) : filename;
    const pathData = normalizePathData(data);
    const result = this.#inner.getAssetPathWithInfo(template, pathData, info);
    Object.assign(info, result.info);
    return { path: result.path, info };
  }

  getLogger(name: string | (() => string)) {
    if (!name) {
      throw new TypeError('Compilation.getLogger(name) called without a name');
    }

    let logName = name;
    let logEntries: LogEntry[] | undefined;

    return new Logger(
      (type, args) => {
        if (typeof logName === 'function') {
          logName = logName();
          if (!logName) {
            throw new TypeError(
              'Compilation.getLogger(name) called with a function not returning a name',
            );
          }
        }

        const logEntry: LogEntry = {
          time: Date.now(),
          type,
          args,
        };
        // Share the accessor and object shape without capturing each log call.
        // Select by the original type: hooks can subsequently change logEntry.type.
        Object.defineProperty(
          logEntry,
          'trace',
          type === LogType.warn ||
            type === LogType.error ||
            type === LogType.trace
            ? logEntryTraceDescriptor
            : logEntryNoTraceDescriptor,
        );

        if (this.hooks.log.call(logName, logEntry) === undefined) {
          if (logEntry.type === LogType.profileEnd) {
            if (typeof console.profileEnd === 'function') {
              console.profileEnd(`[${logName}] ${logEntry.args[0]}`);
            }
          }
          if (logEntries === undefined) {
            logEntries = this.logging.get(logName);
            if (logEntries === undefined) {
              logEntries = [];
              this.logging.set(logName, logEntries);
            }
          }
          logEntries.push(logEntry);
          if (logEntry.type === LogType.profile) {
            if (typeof console.profile === 'function') {
              console.profile(`[${logName}] ${logEntry.args[0]}`);
            }
          }
        }
      },
      (childName): Logger => {
        let normalizedChildName = childName;
        if (typeof logName === 'function') {
          if (typeof normalizedChildName === 'function') {
            return this.getLogger(() => {
              if (typeof logName === 'function') {
                logName = logName();
                if (!logName) {
                  throw new TypeError(
                    'Compilation.getLogger(name) called with a function not returning a name',
                  );
                }
              }
              if (typeof normalizedChildName === 'function') {
                normalizedChildName = normalizedChildName();
                if (!normalizedChildName) {
                  throw new TypeError(
                    'Logger.getChildLogger(name) called with a function not returning a name',
                  );
                }
              }
              return `${logName}/${normalizedChildName}`;
            });
          }
          return this.getLogger(() => {
            if (typeof logName === 'function') {
              logName = logName();
              if (!logName) {
                throw new TypeError(
                  'Compilation.getLogger(name) called with a function not returning a name',
                );
              }
            }
            return `${logName}/${normalizedChildName}`;
          });
        }
        if (typeof normalizedChildName === 'function') {
          return this.getLogger(() => {
            if (typeof normalizedChildName === 'function') {
              normalizedChildName = normalizedChildName();
              if (!normalizedChildName) {
                throw new TypeError(
                  'Logger.getChildLogger(name) called with a function not returning a name',
                );
              }
            }
            return `${logName}/${normalizedChildName}`;
          });
        }
        return this.getLogger(`${logName}/${normalizedChildName}`);
      },
    );
  }

  get __internal__addedFileDependencies() {
    return this.#fileSystemDependencies.fileDependencies.added;
  }

  get __internal__removedFileDependencies() {
    return this.#fileSystemDependencies.fileDependencies.removed;
  }

  get __internal__addedContextDependencies() {
    return this.#fileSystemDependencies.contextDependencies.added;
  }

  get __internal__removedContextDependencies() {
    return this.#fileSystemDependencies.contextDependencies.removed;
  }

  get __internal__addedMissingDependencies() {
    return this.#fileSystemDependencies.missingDependencies.added;
  }

  get __internal__removedMissingDependencies() {
    return this.#fileSystemDependencies.missingDependencies.removed;
  }

  fileDependencies: FileSystemDependencies;
  contextDependencies: FileSystemDependencies;
  missingDependencies: FileSystemDependencies;
  buildDependencies: FileSystemDependencies;

  getStats() {
    return new Stats(this);
  }

  createChildCompiler(
    name: string,
    outputOptions: OutputNormalized,
    plugins?: (RspackPluginInstance | Falsy)[],
  ) {
    const idx = this.childrenCounters[name] || 0;
    this.childrenCounters[name] = idx + 1;
    return this.compiler.createChildCompiler(
      this,
      name,
      idx,
      outputOptions,
      plugins,
    );
  }

  #rebuildModuleTask = new AsyncTask<string, Module>(
    (moduleIdentifiers, doneWork) => {
      this.#inner.rebuildModule(
        moduleIdentifiers,
        (err: Error | null, modules: (Module | null)[]) => {
          /*
           * 	TODO:
           *	batch all call parameters, once a module is failed, we cannot know which module
           * 	is failed to rebuild, we have to make all modules failed, this should be improved
           *	in the future
           */
          if (err) {
            doneWork(new Array(moduleIdentifiers.length).fill([err, null]));
          } else {
            doneWork(
              moduleIdentifiers.map((identifier, index) => {
                const module = modules[index];
                return module
                  ? [null, module]
                  : [
                      new Error(
                        `Cannot rebuild module ${identifier}: it is no longer in the module graph.`,
                      ),
                      null,
                    ];
              }),
            );
          }
        },
      );
    },
  );

  rebuildModule(
    module: Module,
    f: (err: Error | null, module: Module | null) => void,
  ) {
    this.#rebuildModuleTask.exec(module.identifier(), f);
  }

  addRuntimeModule(chunk: Chunk, runtimeModule: RuntimeModule) {
    runtimeModule.attach(this, chunk, this.chunkGraph);
    this.#inner.addRuntimeModule(
      chunk,
      RuntimeModule.__to_binding(runtimeModule),
    );
  }

  addInclude(
    context: string,
    dependency: ReturnType<typeof EntryPlugin.createDependency>,
    options: EntryOptions,
    callback: (err?: null | WebpackError, module?: Module) => void,
  ) {
    this.#addIncludeDispatcher.call(context, dependency, options, callback);
  }

  addEntry(
    context: string,
    dependency: ReturnType<typeof EntryPlugin.createDependency>,
    optionsOrName: EntryOptions | string,
    callback: (err?: null | WebpackError, module?: Module) => void,
  ) {
    const options =
      typeof optionsOrName === 'object'
        ? optionsOrName
        : { name: optionsOrName };
    this.#addEntryDispatcher.call(context, dependency, options, callback);
  }

  getWarnings(): WebpackError[] {
    return this.hooks.processWarnings.call(this.#inner.getWarnings());
  }

  getErrors(): WebpackError[] {
    return this.#inner.getErrors();
  }

  /**
   * Get the `Source` of a given asset filename.
   *
   * Note: This is not a webpack public API, maybe removed in the future.
   *
   * @internal
   */
  __internal__getAssetSource(filename: string): Source | void {
    const rawSource = this.#inner.getAssetSource(filename);
    if (!rawSource) {
      return;
    }
    return SourceAdapter.fromBinding(
      rawSource,
      this.#inner.getAssetNativeSource(filename),
    );
  }

  /**
   * Set the `Source` of an given asset filename.
   *
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__setAssetSource(filename: string, source: Source) {
    this.#inner.setAssetSource(filename, SourceAdapter.toBinding(source));
  }

  /**
   * Delete the `Source` of an given asset filename.
   *
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__deleteAssetSource(filename: string) {
    this.#inner.deleteAssetSource(filename);
  }

  /**
   * Get a list of asset filenames.
   *
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__getAssetFilenames(): string[] {
    return this.#inner.getAssetFilenames();
  }

  /**
   * Test if an asset exists.
   *
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal__hasAsset(name: string): boolean {
    return this.#inner.hasAsset(name);
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  get __internal__id(): CompilationId {
    return this.#inner.id;
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  static __internal__from_binding(
    native: JsCompilation,
  ): Compilation | undefined {
    return compilationByBinding.get(native);
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  static __internal__getById(id: CompilationId): Compilation | undefined {
    const native = binding.JsCompilation.getById(id);
    return native ? compilationByBinding.get(native) : undefined;
  }

  /**
   * Note: This is not a webpack public API, maybe removed in future.
   *
   * @internal
   */
  __internal_getInner() {
    return this.#inner;
  }

  get __internal__shutdown() {
    return this.#shutdown;
  }

  set __internal__shutdown(shutdown) {
    this.#shutdown = shutdown;
  }

  seal() {}
  unseal() {}

  static PROCESS_ASSETS_STAGE_ADDITIONAL = -2000;
  static PROCESS_ASSETS_STAGE_PRE_PROCESS = -1000;
  static PROCESS_ASSETS_STAGE_DERIVED = -200;
  static PROCESS_ASSETS_STAGE_ADDITIONS = -100;
  static PROCESS_ASSETS_STAGE_NONE = 0;
  static PROCESS_ASSETS_STAGE_OPTIMIZE = 100;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_COUNT = 200;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_COMPATIBILITY = 300;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE = 400;
  static PROCESS_ASSETS_STAGE_DEV_TOOLING = 500;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_INLINE = 700;
  static PROCESS_ASSETS_STAGE_SUMMARIZE = 1000;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_HASH = 2500;
  static PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER = 3000;
  static PROCESS_ASSETS_STAGE_ANALYSE = 4000;
  static PROCESS_ASSETS_STAGE_REPORT = 5000;
}

export function getCompilationById(id: CompilationId): Compilation | undefined {
  return Compilation.__internal__getById(id);
}

export const originalCreateStatsFactory =
  Compilation.prototype.createStatsFactory;

// The AddEntryItemDispatcher class has two responsibilities:
//
// 1. It is responsible for combining multiple addInclude/addEntry calls that occur within the same event loop.
// The purpose of this is to send these combined calls to the add_include/add_entry method on the Rust side in a unified manner, thereby optimizing the call process and avoiding the overhead of multiple scattered calls.
//
// 2. It should be noted that the add_include/add_entry methods on the Rust side has a limitation. It does not allow multiple calls to execute in parallel.
// Based on this limitation, the AddEntryItemDispatcher class needs to properly coordinate and schedule the calls to ensure compliance with this execution rule.
class AddEntryItemDispatcher {
  #inner:
    binding.JsCompilation['addInclude'] | binding.JsCompilation['addEntry'];
  #running: boolean;
  #args: [
    string,
    binding.EntryDependency,
    binding.JsEntryOptions | undefined,
  ][] = [];
  #cbs: ((err?: null | WebpackError, module?: Module) => void)[] = [];

  #execute = () => {
    if (this.#running) {
      return;
    }

    const args = this.#args;
    this.#args = [];
    const cbs = this.#cbs;
    this.#cbs = [];
    this.#inner(args, (wholeErr, results) => {
      if (this.#args.length !== 0) {
        queueMicrotask(this.#execute.bind(this));
      }

      if (wholeErr) {
        const webpackError = new WebpackError(wholeErr.message);
        for (const cb of cbs) {
          cb(webpackError);
        }
        return;
      }
      for (let i = 0; i < results.length; i++) {
        const [errMsg, module] = results[i];
        const cb = cbs[i];
        cb(errMsg ? new WebpackError(errMsg) : null, module);
      }
    });
  };

  constructor(
    binding:
      binding.JsCompilation['addInclude'] | binding.JsCompilation['addEntry'],
  ) {
    this.#inner = binding;
    this.#running = false;
  }

  call(
    context: string,
    dependency: ReturnType<typeof EntryPlugin.createDependency>,
    options: EntryOptions,
    callback: (err?: null | WebpackError, module?: Module) => void,
  ) {
    if (this.#args.length === 0) {
      queueMicrotask(this.#execute.bind(this));
    }

    this.#args.push([context, dependency, options as any]);
    this.#cbs.push(callback);
  }
}

export class EntryData {
  dependencies: Dependency[];
  includeDependencies: Dependency[];
  options: binding.JsEntryOptions;

  static __from_binding(binding: binding.JsEntryData): EntryData {
    return new EntryData(binding);
  }

  private constructor(binding: binding.JsEntryData) {
    this.dependencies = binding.dependencies;
    this.includeDependencies = binding.includeDependencies;
    this.options = binding.options;
  }
}

export class Entries implements Map<string, EntryData> {
  #data: binding.JsEntries;

  constructor(data: binding.JsEntries) {
    this.#data = data;
  }

  clear(): void {
    this.#data.clear();
  }

  forEach(
    callback: (
      value: EntryData,
      key: string,
      map: Map<string, EntryData>,
    ) => void,
    thisArg?: any,
  ): void {
    for (const [key, binding] of this) {
      const value = EntryData.__from_binding(binding);
      callback.call(thisArg, value, key, this);
    }
  }

  get size(): number {
    return this.#data.size;
  }

  *entries(): ReturnType<Map<string, EntryData>['entries']> {
    for (const key of this.keys()) {
      yield [key, this.get(key)!];
    }
  }

  values(): ReturnType<Map<string, EntryData>['values']> {
    return this.#data.values().map(EntryData.__from_binding)[Symbol.iterator]();
  }

  [Symbol.iterator](): ReturnType<Map<string, EntryData>['entries']> {
    return this.entries();
  }

  readonly [Symbol.toStringTag] = 'Map';

  has(key: string): boolean {
    return this.#data.has(key);
  }

  set(key: string, value: EntryData): this {
    this.#data.set(key, value);
    return this;
  }

  delete(key: string): boolean {
    return this.#data.delete(key);
  }

  getOrInsert(key: string, defaultValue: EntryData): EntryData {
    if (this.has(key)) {
      return this.get(key)!;
    }

    this.set(key, defaultValue);
    return this.get(key)!;
  }

  getOrInsertComputed(
    key: string,
    callback: (key: string) => EntryData,
  ): EntryData {
    if (this.has(key)) {
      return this.get(key)!;
    }

    this.set(key, callback(key));
    return this.get(key)!;
  }

  get(key: string): EntryData | undefined {
    const binding = this.#data.get(key);
    return binding ? EntryData.__from_binding(binding) : undefined;
  }

  keys(): ReturnType<Map<string, EntryData>['keys']> {
    return this.#data.keys()[Symbol.iterator]();
  }
}
