import {
  formatDiagnostic,
  type JsExecuteModuleResult,
  type JsLoaderDescriptor,
  type JsLoaderItemState,
  type JsLoaderRunEffects,
  type JsLoaderRunState,
  JsLoaderState,
  type JsResolver,
  JsRspackSeverity,
  type RawResolveOptionsWithDependencyType,
} from '@rspack/binding';
import {
  OriginalSource,
  RawSource,
  type Source,
  SourceMapSource,
} from 'webpack-sources';

import type { Compilation } from '../Compilation';
import type {
  Diagnostic,
  ImportModuleOptions,
  LoaderContext,
  RawSourceMap,
  ResolveCallback,
} from '../config/adapterRuleUse';
import type { Loader, Mode } from '../config/types';
import { type ResolveContext, Resolver } from '../Resolver';
import { NonErrorEmittedError, type RspackError } from '../RspackError';
import {
  isNil,
  serializeObject,
  stringifyLoaderObject,
  toBuffer,
  toObject,
} from '../util';
import { createHash } from '../util/createHash';
import {
  absolutify,
  contextify,
  makePathsRelative,
  parseResource,
  parseResourceWithoutFragment,
} from '../util/identifier';
import { memoize } from '../util/memoize';
import {
  getRawResolveOptionsWithDependencyType,
  ResolveOptionsCache,
  type ResolveOptionsWithDependencyType,
} from '../util/resolveOptionsCache';
import {
  createCodeFilterTextCache,
  invalidateCodeFilterTextCache,
  matchesCodeFilter,
} from './codeFilter';
import { hasDependencyChanges, LoaderDependenciesState } from './dependencies';
import { ModuleError, ModuleWarning } from './ModuleError';
import {
  convertArgs,
  dirname,
  getLoaderOptions,
  runSyncOrAsync,
  stringifyLoaderRequest,
} from './utils';

export type LoaderObjectOptions =
  string | (object & { ident?: unknown }) | null;

export interface LoaderOptionsResolver {
  parseCache?: object;
  resolveIdent?: (ident: string) => LoaderObjectOptions | undefined;
}

export class LoaderObject {
  request: string;
  path: string;
  query: string;
  fragment: string;
  options?: LoaderObjectOptions;
  ident: string | null;
  normal?: Function | null;
  pitch?: Function | null;
  raw?: boolean | null;
  type?: 'module' | 'commonjs';
  parallel: boolean;
  #descriptor: JsLoaderDescriptor;
  #state: JsLoaderItemState;

  constructor(
    descriptor: JsLoaderDescriptor,
    state: JsLoaderItemState,
    optionsResolver: LoaderOptionsResolver,
  ) {
    const splittedRequest = parseResourceWithoutFragment(
      descriptor.loader,
      optionsResolver.parseCache,
    );
    this.path = splittedRequest.path;
    this.fragment = '';
    this.options = splittedRequest.query
      ? splittedRequest.query.slice(1)
      : undefined;
    this.ident = null;
    this.normal = null;
    this.pitch = null;
    this.raw = null;

    if (typeof this.options === 'string' && this.options[0] === '?') {
      const ident = this.options.slice(1);
      this.ident = ident;
      if (ident === '[[missing ident]]') {
        throw new Error(
          'No ident is provided by referenced loader. ' +
            'When using a function for Rule.use in config you need to ' +
            "provide an 'ident' property for referenced loader options.",
        );
      }
      if (!optionsResolver.resolveIdent) {
        throw new Error('Invalid ident is provided by referenced loader');
      }
      this.options = optionsResolver.resolveIdent(ident);
    }

    // CHANGE: `rspack_core` returns empty string for `undefined` type.
    // Comply to webpack test case: tests/webpack-test/cases/loaders/cjs-loader-type/index.js
    this.type =
      descriptor.type === ''
        ? undefined
        : (descriptor.type as LoaderObject['type']);
    if (this.ident) this.query = `??${this.ident}`;
    else if (this.options === null) this.query = '';
    else if (this.options === undefined) this.query = '';
    else if (typeof this.options === 'string') this.query = `?${this.options}`;
    else if (this.options.ident) this.query = `??${this.options.ident}`;
    else this.query = `?${JSON.stringify(this.options)}`;

    this.request = stringifyLoaderRequest(this.path, this.query, this.fragment);
    this.parallel = descriptor.parallel ?? false;
    this.#descriptor = descriptor;
    this.#state = state;
    this.#state.data = this.#state.data ?? {};
  }

  get data() {
    return this.#state.data;
  }

  set data(value: JsLoaderItemState['data']) {
    this.#state.data = value;
  }

  get pitchExecuted() {
    return this.#state.pitchExecuted;
  }

  set pitchExecuted(value: boolean) {
    if (!value) {
      throw new Error('pitchExecuted should be true');
    }

    this.#state.pitchExecuted = true;
  }

  get normalExecuted() {
    return this.#state.normalExecuted;
  }

  set normalExecuted(value: boolean) {
    if (!value) {
      throw new Error('normalExecuted should be true');
    }

    this.#state.normalExecuted = true;
  }

  /**
   * @internal This field is rspack internal. Do not edit.
   */
  get cache() {
    return this.#descriptor.cache;
  }

  /**
   * @internal This field is rspack internal. Do not edit.
   */
  get codeFilter() {
    return this.#descriptor.codeFilter;
  }

  /**
   * @internal This field is rspack internal. Do not edit.
   */
  get filterMatched() {
    return this.#state.filterMatched;
  }

  set filterMatched(value: boolean) {
    if (!value) {
      throw new Error('filterMatched should be true');
    }

    this.#state.filterMatched = true;
  }

  shouldSkipNormal(
    content: unknown,
    cache: ReturnType<typeof createCodeFilterTextCache>,
  ) {
    const codeFilter = this.#descriptor.codeFilter;
    if (!codeFilter || this.#state.filterMatched) return false;
    const matched = matchesCodeFilter(codeFilter, content, cache);
    if (matched === false) return true;
    if (matched) this.#state.filterMatched = true;
    return false;
  }
}

export function normalizeExecutionError(e: unknown): RspackError {
  if (typeof e !== 'object' || e === null) {
    const error = new Error(
      `(Emitted value instead of an instance of Error) ${e}`,
    );
    error.name = 'NonErrorEmittedError';
    return error;
  }
  return e as RspackError;
}

export function pushFormattedDiagnostic(
  compilation: Compilation,
  diagnostic: Diagnostic,
  moduleIdentifier: string,
): void {
  const formatted = Object.assign({}, diagnostic, {
    message:
      diagnostic.severity === 'warning'
        ? `ModuleWarning: ${diagnostic.message}`
        : `ModuleError: ${diagnostic.message}`,
    moduleIdentifier,
  });
  compilation.__internal__pushDiagnostic(formatDiagnostic(formatted));
}

export function wrapInitialPathInfo(
  filename: string,
  initialInfo: Record<string, any> | undefined,
) {
  return initialInfo
    ? (_pathData: unknown, info?: Record<string, any>) => {
        Object.assign(info!, initialInfo);
        return filename;
      }
    : filename;
}

export function defineLoaderRequestProperties(
  loaderContext: LoaderContext,
): void {
  Object.defineProperty(loaderContext, 'request', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'remainingRequest', {
    enumerable: true,
    get: () => {
      if (
        loaderContext.loaderIndex >= loaderContext.loaders.length - 1 &&
        !loaderContext.resource
      ) {
        return '';
      }
      return loaderContext.loaders
        .slice(loaderContext.loaderIndex + 1)
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!');
    },
  });
  Object.defineProperty(loaderContext, 'currentRequest', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .slice(loaderContext.loaderIndex)
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'previousRequest', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .slice(0, loaderContext.loaderIndex)
        .map((o) => o.request)
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'query', {
    enumerable: true,
    get: () => {
      const entry = loaderContext.loaders[loaderContext.loaderIndex];
      const opts = entry.options;
      return opts && typeof opts === 'object'
        ? opts
        : entry.ident && opts === undefined
          ? ''
          : entry.query;
    },
  });
}

export function defineLoaderDataProperty(loaderContext: LoaderContext): void {
  Object.defineProperty(loaderContext, 'data', {
    enumerable: true,
    get: () => loaderContext.loaders[loaderContext.loaderIndex].data,
    set: (data) =>
      (loaderContext.loaders[loaderContext.loaderIndex].data = data),
  });
}

export function createLoaderUtils(
  contextDirectory: string | null | undefined,
  pathCacheRoot: object | undefined,
  getHashFunction?: () => Parameters<typeof createHash>[0] | undefined,
): LoaderContext['utils'] {
  const getAbsolutify = memoize(() => absolutify.bindCache(pathCacheRoot));
  const getAbsolutifyInContext = memoize(() =>
    absolutify.bindContextCache(contextDirectory!, pathCacheRoot),
  );
  const getContextify = memoize(() => contextify.bindCache(pathCacheRoot));
  const getContextifyInContext = memoize(() =>
    contextify.bindContextCache(contextDirectory!, pathCacheRoot),
  );
  return {
    absolutify: (context, request) =>
      contextDirectory && context === contextDirectory
        ? getAbsolutifyInContext()(request)
        : getAbsolutify()(context, request),
    contextify: (context, request) =>
      contextDirectory && context === contextDirectory
        ? getContextifyInContext()(request)
        : getContextify()(context, request),
    createHash: (type) => createHash(type || getHashFunction?.() || 'xxhash64'),
  };
}

export function createEmittedFileSource(
  name: string,
  content: string | Buffer,
  sourceMapArg: string | RawSourceMap | undefined,
  contextDirectory: string | null,
  sourceMap: boolean,
  simpleSourceMap: boolean,
  root?: object,
): Source | undefined {
  let source: Source | undefined;
  if (sourceMapArg) {
    if (typeof sourceMapArg === 'string' && (sourceMap || simpleSourceMap)) {
      source = new OriginalSource(
        content,
        makePathsRelative(contextDirectory!, sourceMapArg, root),
      );
    }

    if (sourceMap) {
      source = new SourceMapSource(
        content,
        name,
        typeof sourceMapArg === 'string'
          ? makePathsRelative(contextDirectory!, sourceMapArg, root)
          : sourceMapArg,
      );
    }
  } else {
    source = new RawSource(content);
  }
  return source;
}

export type NativeLoaderResolverGetter = (
  options?: RawResolveOptionsWithDependencyType,
) => JsResolver;

export class LoaderResolverCache {
  #cache = new ResolveOptionsCache<Resolver>();

  get(
    getNativeResolver: NativeLoaderResolverGetter,
    options?: ResolveOptionsWithDependencyType,
  ): Resolver {
    return this.#cache.getOrCreate(
      options,
      (key) =>
        new Resolver(
          getNativeResolver(getRawResolveOptionsWithDependencyType(key)),
        ),
    );
  }
}

export type NativeImportModuleFn = (
  request: string,
  layer: string | undefined,
  publicPath: ImportModuleOptions['publicPath'],
  baseUri: string | undefined,
  originalModule: string,
  originalModuleContext: string | null,
  callback: (err?: Error | null, res?: JsExecuteModuleResult) => void,
) => void;

export interface InitCommonLoaderContextOptions {
  resource: string;
  hot: boolean;
  mode: Mode | undefined;
  sourceMap: boolean;
  rootContext: string;
  loaderOptions?: Loader;
  loaders: LoaderObject[];
  state: JsLoaderRunState;
  effects: JsLoaderRunEffects;
  getResolver: (options?: ResolveOptionsWithDependencyType) => Resolver;
  importModuleNative: NativeImportModuleFn;
  takeModuleExecutionResult: (
    id: number,
    callback: (err: unknown, exports?: unknown) => void,
  ) => void;
  getModuleIdentifier: () => string;
  getHashFunction?: () => string;
  pathCacheRoot?: object;
  sourceMapRoot?: object;
  onImportTraceStart?: () => void;
  onImportTraceEnd?: () => void;
}

export function initCommonLoaderContext(
  loaderContext: LoaderContext,
  receiver: LoaderContext,
  {
    resource,
    hot,
    mode,
    sourceMap,
    rootContext,
    loaderOptions,
    loaders,
    state,
    effects,
    getResolver,
    importModuleNative,
    takeModuleExecutionResult,
    getModuleIdentifier,
    getHashFunction,
    pathCacheRoot,
    sourceMapRoot,
    onImportTraceStart,
    onImportTraceEnd,
  }: InitCommonLoaderContextOptions,
): {
  contextDirectory: string | null;
  getDependencies: () => LoaderDependenciesState | undefined;
} {
  const splittedResource = resource && parseResource(resource);
  const resourcePath = splittedResource ? splittedResource.path : undefined;
  const resourceQuery = splittedResource ? splittedResource.query : undefined;
  const resourceFragment = splittedResource
    ? splittedResource.fragment
    : undefined;
  const contextDirectory = resourcePath ? dirname(resourcePath) : null;

  const { addedDependencies, removedDependencies } = state;
  let dependencies: LoaderDependenciesState | undefined;
  const getDependencyState = () =>
    (dependencies ??= new LoaderDependenciesState(
      state.dependencies,
      addedDependencies,
      removedDependencies,
    ));

  // Changes from an earlier loader stage must be merged even if this one adds none.
  if (hasDependencyChanges(addedDependencies, removedDependencies)) {
    getDependencyState();
  }

  loaderContext.loaders = loaders;
  loaderContext.version = 2;
  loaderContext.hot = hot;
  loaderContext.mode = mode;
  loaderContext.sourceMap = sourceMap;
  loaderContext.context = contextDirectory;
  loaderContext.resourcePath = resourcePath!;
  loaderContext.resourceQuery = resourceQuery!;
  loaderContext.resourceFragment = resourceFragment!;

  loaderContext.dependency = loaderContext.addDependency =
    function addDependency(file) {
      getDependencyState().addFile(file);
    };
  loaderContext.addContextDependency = function addContextDependency(context) {
    getDependencyState().addContext(context);
  };
  loaderContext.addMissingDependency = function addMissingDependency(missing) {
    getDependencyState().addMissing(missing);
  };
  loaderContext.addBuildDependency = function addBuildDependency(file) {
    getDependencyState().addBuild(file);
  };
  loaderContext.getDependencies = function getDependencies() {
    return getDependencyState().fileDependencies();
  };
  loaderContext.getContextDependencies = function getContextDependencies() {
    return getDependencyState().contextDependencies();
  };
  loaderContext.getMissingDependencies = function getMissingDependencies() {
    return getDependencyState().missingDependencies();
  };
  loaderContext.clearDependencies = function clearDependencies() {
    getDependencyState().clearDependencies();
    state.cacheable = true;
  };

  loaderContext.importModule = function importModule(
    request: string,
    userOptions?: ImportModuleOptions,
    callback?: (err?: null | Error, exports?: any) => any,
  ) {
    const options = userOptions ?? {};
    let traceEnded = false;
    const endImportTrace = () => {
      if (!traceEnded) {
        traceEnded = true;
        onImportTraceEnd?.();
      }
    };
    const finalCallback = (
      onError: (err: any) => void,
      onDone: (res: any) => void,
    ) => {
      return (err?: Error | null, res?: JsExecuteModuleResult) => {
        if (err) {
          endImportTrace();
          onError(err);
          return;
        }
        const result = res!;
        for (const dep of result.buildDependencies) {
          loaderContext.addBuildDependency(dep);
        }
        for (const dep of result.contextDependencies) {
          loaderContext.addContextDependency(dep);
        }
        for (const dep of result.missingDependencies) {
          loaderContext.addMissingDependency(dep);
        }
        for (const dep of result.fileDependencies) {
          loaderContext.addDependency(dep);
        }
        if (result.cacheable === false) {
          loaderContext.cacheable(false);
        }
        endImportTrace();

        let delivered = false;
        const deliver = (err: unknown, exports?: unknown) => {
          delivered = true;
          if (err != null) {
            onError(err);
          } else if (result.errors.length === 1) {
            onError(result.errors[0]);
          } else if (result.errors.length > 1) {
            const error = new AggregateError(
              result.errors,
              result.errors.map((item: RspackError) => item.message).join('\n'),
            );
            (error as RspackError).hideStack = true;
            onError(error);
          } else {
            onDone(exports);
          }
        };

        try {
          takeModuleExecutionResult(result.id, deliver);
        } catch (err) {
          if (delivered) {
            throw err;
          }
          onError(err);
        }
      };
    };

    const runImport = (
      onError: (err: any) => void,
      onDone: (res: any) => void,
    ) => {
      onImportTraceStart?.();
      try {
        importModuleNative(
          request,
          options.layer,
          options.publicPath,
          options.baseUri,
          getModuleIdentifier(),
          loaderContext.context,
          finalCallback(onError, onDone),
        );
      } catch (err) {
        endImportTrace();
        throw err;
      }
    };

    if (!callback) {
      return new Promise((resolve, reject) => {
        runImport(reject, resolve);
      });
    }
    runImport(
      (err) => callback(err),
      (res) => callback(undefined, res),
    );
  } as LoaderContext['importModule'];

  Object.defineProperty(loaderContext, 'resource', {
    enumerable: true,
    get: () => {
      if (loaderContext.resourcePath === undefined) return undefined;
      return stringifyLoaderRequest(
        loaderContext.resourcePath,
        loaderContext.resourceQuery,
        loaderContext.resourceFragment,
      );
    },
    set: (value) => {
      const splitted = value && parseResource(value);
      loaderContext.resourcePath = splitted ? splitted.path : undefined!;
      loaderContext.resourceQuery = splitted ? splitted.query : undefined!;
      loaderContext.resourceFragment = splitted
        ? splitted.fragment
        : undefined!;
    },
  });
  defineLoaderRequestProperties(loaderContext);

  Object.assign(loaderContext, loaderOptions);

  loaderContext.rootContext = rootContext;

  const getResolveContext = (): ResolveContext => ({
    fileDependencies: {
      add: (d) => {
        loaderContext.addDependency(d);
      },
    },
    contextDependencies: {
      add: (d) => {
        loaderContext.addContextDependency(d);
      },
    },
    missingDependencies: {
      add: (d) => {
        loaderContext.addMissingDependency(d);
      },
    },
  });

  loaderContext.resolve = function resolve(context, request, callback) {
    getResolver().resolve({}, context, request, getResolveContext(), callback);
  };

  loaderContext.getResolve = function getResolve(options) {
    const child = getResolver(options);

    function resolveWithOptions(
      context: string,
      request: string,
      callback: ResolveCallback,
    ): void;
    function resolveWithOptions(
      context: string,
      request: string,
    ): Promise<string | false | undefined>;
    function resolveWithOptions(
      context: string,
      request: string,
      callback?: ResolveCallback,
    ) {
      if (callback) {
        child.resolve({}, context, request, getResolveContext(), callback);
        return;
      }
      // TODO: (type) our native resolver return value is "string | false" but webpack type is "string"
      return new Promise<string | false | undefined>((resolve, reject) => {
        child.resolve(
          {},
          context,
          request,
          getResolveContext(),
          (err, result) => {
            if (err) reject(err);
            else resolve(result);
          },
        );
      });
    }

    return resolveWithOptions;
  };

  // The public API intentionally accepts only Error instances. Keep these runtime checks for
  // untyped JavaScript loaders that pass strings or other non-Error values.
  loaderContext.emitError = function emitError(e) {
    if (!(e instanceof Error)) {
      e = new NonErrorEmittedError(e);
    }
    const error = new ModuleError(e, {
      from: stringifyLoaderObject(
        loaderContext.loaders[loaderContext.loaderIndex],
      ),
    });
    (effects.diagnostics ??= []).push({
      error,
      severity: JsRspackSeverity.Error,
    });
  };
  loaderContext.emitWarning = function emitWarning(e) {
    if (!(e instanceof Error)) {
      e = new NonErrorEmittedError(e);
    }
    const warning = new ModuleWarning(e, {
      from: stringifyLoaderObject(
        loaderContext.loaders[loaderContext.loaderIndex],
      ),
    });
    (effects.diagnostics ??= []).push({
      error: warning,
      severity: JsRspackSeverity.Warn,
    });
  };

  loaderContext.getOptions = () => getLoaderOptions(receiver);

  Object.defineProperty(loaderContext, 'loaderIndex', {
    enumerable: true,
    get: () => state.loaderIndex,
    set: (loaderIndex: number) => (state.loaderIndex = loaderIndex),
  });
  Object.defineProperty(loaderContext, 'cacheable', {
    enumerable: true,
    get: () => (cacheable?: boolean) => {
      if (cacheable === false) {
        state.cacheable = cacheable;
      }
    },
  });
  defineLoaderDataProperty(loaderContext);

  loaderContext.emitFile = function emitFile(
    name,
    content,
    sourceMapArg?,
    assetInfo?,
  ) {
    const module = loaderContext._module;
    const source = createEmittedFileSource(
      name,
      content,
      sourceMapArg,
      contextDirectory,
      loaderContext.sourceMap,
      module.useSimpleSourceMap,
      sourceMapRoot,
    );
    module.emitFile(name, source!, assetInfo);
  };

  loaderContext.utils = createLoaderUtils(
    contextDirectory,
    pathCacheRoot,
    getHashFunction,
  );

  /// Rspack private
  loaderContext.__internal__setParseMeta = (key: string, value: string) => {
    (effects.parseMeta ??= {})[key] = value;
  };

  return {
    contextDirectory,
    getDependencies: () => dependencies,
  };
}

export interface ExecuteLoaderChainOptions {
  target: LoaderContext;
  receiver: LoaderContext;
  state: JsLoaderRunState;
  effects: JsLoaderRunEffects;
  loaderState: JsLoaderState;
  loaderChainStart: number;
  loaderChainEnd: number;
  getDependencies: () => LoaderDependenciesState | undefined;
  loadLoader: (loader: LoaderObject) => Promise<void>;
  readAdditionalData?: (state: JsLoaderRunState) => unknown;
  writeAdditionalData?: (state: JsLoaderRunState, value: unknown) => void;
  shouldMarkExecuted?: (loader: LoaderObject) => boolean;
  executeLoader?: (
    loader: LoaderObject,
    fn: Function,
    args: any[],
  ) => Promise<any[]>;
  onLoaderStart?: (loader: LoaderObject) => string | undefined;
  onLoaderEnd?: (loaderName: string | undefined) => void;
}

export async function executeLoaderChain({
  target,
  receiver,
  state,
  effects,
  loaderState,
  loaderChainStart,
  loaderChainEnd,
  getDependencies,
  loadLoader,
  readAdditionalData = (s) => s.additionalData,
  writeAdditionalData = (s, v) => {
    s.additionalData = v || undefined;
  },
  shouldMarkExecuted = () => true,
  executeLoader,
  onLoaderStart,
  onLoaderEnd,
}: ExecuteLoaderChainOptions): Promise<void> {
  const runLoaderFn = async (
    currentLoaderObject: LoaderObject,
    fn: Function,
    args: any[],
  ) => {
    const loaderName = onLoaderStart?.(currentLoaderObject);
    let result: any[];
    if (executeLoader) {
      result = (await executeLoader(currentLoaderObject, fn, args)) || [];
    } else {
      if (loaderState === JsLoaderState.Normal) {
        convertArgs(args, !!currentLoaderObject.raw);
      }
      result = (await runSyncOrAsync(fn, receiver, args)) || [];
    }
    onLoaderEnd?.(loaderName);
    return result;
  };

  try {
    switch (loaderState) {
      case JsLoaderState.Pitching: {
        while (target.loaderIndex < loaderChainEnd) {
          const currentLoaderObject = target.loaders[target.loaderIndex];
          if (currentLoaderObject.pitchExecuted) {
            target.loaderIndex += 1;
            continue;
          }

          await loadLoader(currentLoaderObject);
          const fn = currentLoaderObject.pitch;
          if (!fn) {
            (effects.loadersWithoutPitch ??= []).push(currentLoaderObject.path);
          }
          if (!fn || shouldMarkExecuted(currentLoaderObject)) {
            currentLoaderObject.pitchExecuted = true;
          }
          if (!fn) continue;

          getDependencies()?.resetChanges();
          let args: any[];
          try {
            args = await runLoaderFn(currentLoaderObject, fn, [
              target.remainingRequest,
              target.previousRequest,
              currentLoaderObject.data,
            ]);
          } finally {
            getDependencies()?.mergeChanges();
          }

          const hasArg = args.some((value) => value !== undefined);
          if (hasArg) {
            const [content, sourceMap, additionalData] = args;
            state.content = isNil(content)
              ? null
              : typeof content === 'string'
                ? content
                : toBuffer(content);
            state.sourceMap = serializeObject(sourceMap);
            writeAdditionalData(state, additionalData);
            break;
          }
        }
        break;
      }
      case JsLoaderState.Normal: {
        let content: Parameters<typeof toBuffer>[0] | null | undefined =
          state.content;
        const rawSourceMap = state.sourceMap;
        let sourceMap: string | object | undefined;
        let sourceMapParsed = false;
        let additionalData = readAdditionalData(state);
        const codeFilterTextCache = createCodeFilterTextCache();

        while (target.loaderIndex >= loaderChainStart) {
          const currentLoaderObject = target.loaders[target.loaderIndex];
          if (currentLoaderObject.normalExecuted) {
            target.loaderIndex--;
            continue;
          }
          if (
            currentLoaderObject.shouldSkipNormal(content, codeFilterTextCache)
          ) {
            currentLoaderObject.normalExecuted = true;
            target.loaderIndex--;
            continue;
          }

          try {
            await loadLoader(currentLoaderObject);
            const fn = currentLoaderObject.normal;
            if (!fn || shouldMarkExecuted(currentLoaderObject)) {
              currentLoaderObject.normalExecuted = true;
            }
            if (!fn) continue;

            // Parse source map lazily only when a JavaScript loader consumes it.
            if (!sourceMapParsed) {
              sourceMap = isNil(rawSourceMap)
                ? undefined
                : toObject(rawSourceMap);
              sourceMapParsed = true;
            }

            [content, sourceMap, additionalData] = await runLoaderFn(
              currentLoaderObject,
              fn,
              [content, sourceMap, additionalData],
            );
            invalidateCodeFilterTextCache(codeFilterTextCache);
          } finally {
            getDependencies()?.mergeChanges();
          }
        }

        state.content = isNil(content)
          ? null
          : typeof content === 'string'
            ? content
            : toBuffer(content);
        state.sourceMap = sourceMapParsed
          ? serializeObject(sourceMap)
          : rawSourceMap;
        // Rust has no consumer after the chain finishes; avoid creating an unused JS reference.
        writeAdditionalData(
          state,
          target.loaderIndex < 0 ? undefined : additionalData,
        );
        break;
      }
      default:
        throw new Error(`Unexpected loader runner state: ${loaderState}`);
    }
  } catch (e) {
    effects.error = normalizeExecutionError(e);
    state.content = null;
    state.sourceMap = undefined;
    writeAdditionalData(state, undefined);
  }
}
