/**
 * The following code is modified based on
 * https://github.com/webpack/loader-runner
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/loader-runner/blob/main/LICENSE
 */
import {
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  JsLoaderState,
  type RawResolveOptionsWithDependencyType,
} from '@rspack/binding';

import {
  commitCustomFieldsToRust,
  pickCustomBuildInfoFields,
  replaceCustomBuildInfoFields,
} from '../BuildInfo';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { Diagnostic, LoaderContext } from '../config/adapterRuleUse';
import type { Logger } from '../logging/Logger';
import { NormalModule } from '../NormalModule';
import { JavaScriptTracer } from '../trace';
import { MODULE_BUILD_INFO_SYMBOL } from '../util/symbols';
import { type HandleIncomingRequest, RequestType } from './protocol';
import * as pool from './service';
import {
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  LoaderResolverCache,
  pushFormattedDiagnostic,
} from './shared';
import {
  convertArgs,
  extractLoaderName,
  getCurrentLoader,
  loadLoader,
  runSyncOrAsync,
} from './utils';

export { LoaderObject };

const LOADER_PROCESS_NAME = 'Loader Analysis';
const IS_WASM = Boolean(process.env.WASM);

export function createLoaderRunner(compiler: Compiler) {
  return runLoaders.bind(null, compiler, new LoaderResolverCache());
}

export async function runLoaders(
  compiler: Compiler,
  resolverCache: LoaderResolverCache,
  { inputs, state, context }: JsLoaderRunRequest,
): Promise<JsLoaderRunResult> {
  const effects: JsLoaderRunEffects = {};
  const { hot, resource, loaderState, loaderChainStart, loaderChainEnd } =
    inputs;
  const pitch = loaderState === JsLoaderState.Pitching;

  const traceData = JavaScriptTracer.isEnabled()
    ? {
        uuid: JavaScriptTracer.uuid(),
        args: {
          is_pitch: pitch,
          resource: resource,
        },
      }
    : undefined;

  if (traceData) {
    JavaScriptTracer.startAsync({
      name: 'run_js_loaders',
      processName: LOADER_PROCESS_NAME,
      uuid: traceData.uuid,
      ph: 'b',
      args: traceData.args,
    });
  }
  /// Construct `loaderContext`
  const loaderContext = {} as LoaderContext;
  const resolveIdent = (ident: string) => {
    if (!compiler.__internal__ruleSet.references.has(ident)) {
      throw new Error('Invalid ident is provided by referenced loader');
    }
    return compiler.__internal__ruleSet.references.get(ident) as
      LoaderObjectOptions | undefined;
  };
  const loaders = inputs.loaders.map(
    (descriptor, index) =>
      new LoaderObject(descriptor, state.items[index], {
        parseCache: compiler._lastCompilation,
        resolveIdent,
      }),
  );

  const getNativeResolver = (options?: RawResolveOptionsWithDependencyType) =>
    context.getResolver(options);

  const { getDependencies } = initCommonLoaderContext(
    loaderContext,
    loaderContext,
    {
      resource,
      hot,
      mode: compiler.options.mode,
      sourceMap: inputs._module.useSourceMap,
      rootContext: compiler.context,
      loaderOptions: compiler.options.loader,
      loaders,
      state,
      effects,
      getResolver(options) {
        return resolverCache.get(getNativeResolver, options);
      },
      importModuleNative: (...args) => context.importModule(...args),
      takeModuleExecutionResult(id, callback) {
        const res = compiler.__internal__takeModuleExecutionResult(id);
        if (res && !res.ok && res.error != null) {
          callback(res.error);
        } else {
          callback(null, res?.ok ? res.exports : undefined);
        }
      },
      getModuleIdentifier: () => loaderContext._module.identifier(),
      getHashFunction: () =>
        compiler._lastCompilation!.outputOptions.hashFunction!,
      pathCacheRoot: compiler.root,
      sourceMapRoot: compiler,
      onImportTraceStart: traceData
        ? () => {
            JavaScriptTracer.startAsync({
              name: 'importModule',
              processName: LOADER_PROCESS_NAME,
              uuid: traceData.uuid,
              args: traceData.args,
            });
          }
        : undefined,
      onImportTraceEnd: traceData
        ? () => {
            JavaScriptTracer.endAsync({
              name: 'importModule',
              processName: LOADER_PROCESS_NAME,
              uuid: traceData.uuid,
              args: traceData.args,
            });
          }
        : undefined,
    },
  );

  loaderContext.getLogger = function getLogger(name) {
    return compiler._lastCompilation!.getLogger(
      [name, resource].filter(Boolean).join('|'),
    );
  };
  loaderContext.fs = compiler.inputFileSystem!;
  loaderContext.experiments = {
    emitDiagnostic: (diagnostic: Diagnostic) => {
      pushFormattedDiagnostic(
        compiler._lastCompilation!,
        diagnostic,
        inputs._module.identifier(),
      );
    },
  };

  loaderContext._compiler = compiler;
  loaderContext._compilation = compiler._lastCompilation!;
  loaderContext._module = inputs._module;

  let compilation: Compilation | undefined = compiler._lastCompilation;
  let step = 0;
  while (compilation) {
    NormalModule.getCompilationHooks(compilation).loader.call(
      loaderContext,
      loaderContext._module,
    );
    compilation = compilation.compiler.parentCompilation;
    step++;
    if (step > 1000) {
      throw Error(
        'Too many nested child compiler, exceeded max limitation 1000',
      );
    }
  }
  getDependencies()?.mergeChanges();

  const enableParallelism = (
    currentLoaderObject: LoaderObject | null | undefined,
  ) => {
    // A buffer backed by WASM linear memory retains the entire backing store
    // after crossing the worker boundary, so a cached loader must stay on the
    // main thread to avoid copying the whole WASM memory through N-API.
    if (IS_WASM && currentLoaderObject?.cache) return false;

    return Boolean(currentLoaderObject?.parallel);
  };

  const getWorkerLoaderSpan = () => {
    let start = loaderContext.loaderIndex;
    let end = start + 1;

    if (loaderState === JsLoaderState.Pitching) {
      while (
        end < loaderChainEnd &&
        enableParallelism(loaderContext.loaders[end])
      ) {
        end++;
      }
    } else {
      while (
        start > loaderChainStart &&
        enableParallelism(loaderContext.loaders[start - 1])
      ) {
        start--;
      }
    }

    return { start, end };
  };

  const getWorkerLoaderContext = () => {
    const normalModule =
      loaderContext._module instanceof NormalModule
        ? loaderContext._module
        : undefined;
    const workerLoaderSpan = getWorkerLoaderSpan();
    const workerLoaderContext = {
      version: loaderContext.version,
      hot: loaderContext.hot,
      context: loaderContext.context,
      resourcePath: loaderContext.resourcePath,
      resourceQuery: loaderContext.resourceQuery,
      resourceFragment: loaderContext.resourceFragment,
      resource: loaderContext.resource,
      mode: loaderContext.mode,
      sourceMap: loaderContext.sourceMap,
      rootContext: loaderContext.rootContext,
      loaderIndex: loaderContext.loaderIndex,
      loaderChainStart: workerLoaderSpan.start,
      loaderChainEnd: workerLoaderSpan.end,
      loaders: loaderContext.loaders.map((item, index) => {
        let options = item.options;
        // Do not pass options into worker, if it's not prepared to be executed
        // in the worker thread.
        //
        // Aligns yielding strategy within the worker.
        if (
          !enableParallelism(item) ||
          index < workerLoaderSpan.start ||
          index >= workerLoaderSpan.end
        ) {
          options = undefined;
        }
        return {
          ...item,
          options,
          pitch: undefined,
          normal: undefined,
          data: item.data,
          normalExecuted: item.normalExecuted,
          pitchExecuted: item.pitchExecuted,
          codeFilter: item.codeFilter,
          filterMatched: item.filterMatched,
        };
      }),

      __internal__workerInfo: {
        hashFunction: compiler._lastCompilation!.outputOptions.hashFunction!,
      },
      _compiler: {
        options: {
          experiments: {
            css: compiler.options.experiments.css,
          },
        },
      },
      _compilation: {
        hash: compiler._lastCompilation!.hash,
        options: {
          output: {
            // css-loader
            environment: compiler._lastCompilation!.outputOptions.environment,
          },
        },
        // css-loader
        outputOptions: {
          hashSalt: compiler._lastCompilation!.outputOptions.hashSalt,
          hashFunction: compiler._lastCompilation!.outputOptions.hashFunction,
          hashDigest: compiler._lastCompilation!.outputOptions.hashDigest,
          hashDigestLength:
            compiler._lastCompilation!.outputOptions.hashDigestLength,
        },
      },
      _module: {
        type: loaderContext._module.type,
        identifier: loaderContext._module.identifier(),
        matchResource: normalModule?.matchResource,
        request: normalModule?.request,
        userRequest: normalModule?.userRequest,
        rawRequest: normalModule?.rawRequest,
        buildInfo: pickCustomBuildInfoFields(normalModule?.buildInfo),
      },
    } as any;
    Object.assign(workerLoaderContext, compiler.options.loader);
    return workerLoaderContext;
  };

  const getWorkerLoaderHandlers = function (): {
    handleIncomingRequest: HandleIncomingRequest;
  } {
    let loggers: Logger[] | undefined;
    return {
      handleIncomingRequest(requestType, ...args) {
        switch (requestType) {
          case RequestType.AddDependency: {
            loaderContext.addDependency(args[0]);
            break;
          }
          case RequestType.AddContextDependency: {
            loaderContext.addContextDependency(args[0]);
            break;
          }
          case RequestType.AddMissingDependency: {
            loaderContext.addMissingDependency(args[0]);
            break;
          }
          case RequestType.AddBuildDependency: {
            loaderContext.addBuildDependency(args[0]);
            break;
          }
          case RequestType.GetDependencies: {
            return loaderContext.getDependencies();
          }
          case RequestType.GetContextDependencies: {
            return loaderContext.getContextDependencies();
          }
          case RequestType.GetMissingDependencies: {
            return loaderContext.getMissingDependencies();
          }
          case RequestType.ClearDependencies: {
            loaderContext.clearDependencies();
            break;
          }
          case RequestType.Resolve: {
            return new Promise((resolve, reject) => {
              loaderContext.resolve(
                args[0],
                args[1],
                (err, result, resolveRequest) => {
                  if (err) reject(err);
                  else resolve([result, resolveRequest]);
                },
              );
            });
          }
          case RequestType.GetResolve: {
            return new Promise((resolve, reject) => {
              loaderContext.getResolve(args[0])(
                args[1],
                args[2],
                (err, result, resolveRequest) => {
                  if (err) reject(err);
                  else resolve([result, resolveRequest]);
                },
              );
            });
          }
          case RequestType.GetLogger: {
            const [id, name, method, logArgs] = args;
            loggers ??= [];
            const logger = (loggers[id] ??= loaderContext.getLogger(name));
            (logger as any)[method](...logArgs);
            break;
          }
          case RequestType.EmitError: {
            const workerError = args[0];
            const error = new Error(workerError.message);
            error.stack = workerError.stack;
            error.name = workerError.name;
            loaderContext.emitError(error);
            break;
          }
          case RequestType.EmitWarning: {
            const workerError = args[0];
            const error = new Error(workerError.message);
            error.stack = workerError.stack;
            error.name = workerError.name;
            loaderContext.emitWarning(error);
            break;
          }
          case RequestType.EmitFile: {
            const [name, content, sourceMap, assetInfo] = args;
            loaderContext.emitFile(name, content, sourceMap, assetInfo);
            break;
          }
          case RequestType.EmitDiagnostic: {
            const diagnostic = args[0];
            loaderContext.experiments.emitDiagnostic(diagnostic);
            break;
          }
          case RequestType.SetCacheable: {
            const cacheable = args[0];
            loaderContext.cacheable(cacheable);
            break;
          }
          case RequestType.ImportModule: {
            return loaderContext.importModule(args[0], args[1]);
          }
          case RequestType.UpdateLoaderObjects: {
            const updates = args[0];
            for (const [index, item] of loaderContext.loaders.entries()) {
              const update = updates[index];
              item.data = update.data;
              if (update.pitchExecuted) {
                item.pitchExecuted = true;
              }
              if (update.normalExecuted) {
                item.normalExecuted = true;
              }
              if (update.filterMatched) {
                item.filterMatched = true;
              }
            }
            break;
          }
          case RequestType.UpdateBuildInfo: {
            const buildInfo = loaderContext._module?.buildInfo as
              Record<string, unknown> | undefined;
            if (buildInfo) {
              replaceCustomBuildInfoFields(
                buildInfo,
                pickCustomBuildInfoFields(args[0]),
              );
            }
            break;
          }
          case RequestType.CompilationGetPath: {
            const filename = args[0];
            const data = args[1];
            return compiler._lastCompilation!.getPath(filename, data);
          }
          case RequestType.CompilationGetPathWithInfo: {
            const filename = args[0];
            const data = args[1];
            const initialInfo = args[2];
            return compiler._lastCompilation!.getPathWithInfo(
              initialInfo
                ? (_pathData, info) => {
                    Object.assign(info!, initialInfo);
                    return filename;
                  }
                : filename,
              data,
            );
          }
          case RequestType.CompilationGetAssetPath: {
            const filename = args[0];
            const data = args[1];
            return compiler._lastCompilation!.getAssetPath(filename, data);
          }
          case RequestType.CompilationGetAssetPathWithInfo: {
            const filename = args[0];
            const data = args[1];
            const initialInfo = args[2];
            return compiler._lastCompilation!.getAssetPathWithInfo(
              initialInfo
                ? (_pathData, info) => {
                    Object.assign(info!, initialInfo);
                    return filename;
                  }
                : filename,
              data,
            );
          }
          default: {
            throw new Error(`Unknown request type: ${requestType}`);
          }
        }
      },
    };
  };

  const isomorphoicRun = async (fn: Function, args: any[]) => {
    const currentLoaderObject = getCurrentLoader(loaderContext);
    const parallelism = enableParallelism(currentLoaderObject);
    let loaderName: string | undefined;

    if (traceData) {
      loaderName = extractLoaderName(currentLoaderObject!.request);
      JavaScriptTracer.startAsync({
        name: loaderName,
        trackName: loaderName,
        processName: LOADER_PROCESS_NAME,
        uuid: traceData.uuid,
        args: traceData.args,
      });
    }

    let result: any;
    if (parallelism) {
      result =
        (await pool.run(
          currentLoaderObject!.request,
          {
            loaderContext: getWorkerLoaderContext(),
            loaderState,
            args,
          },
          getWorkerLoaderHandlers(),
        )) || [];
    } else {
      if (loaderState === JsLoaderState.Normal)
        convertArgs(args, !!currentLoaderObject?.raw);
      result = (await runSyncOrAsync(fn, loaderContext, args)) || [];
    }

    if (traceData) {
      JavaScriptTracer.endAsync({
        name: loaderName!,
        trackName: loaderName!,
        processName: LOADER_PROCESS_NAME,
        uuid: traceData.uuid,
        args: traceData.args,
      });
    }

    return result;
  };

  await executeLoaderChain({
    target: loaderContext,
    receiver: loaderContext,
    state,
    effects,
    loaderState,
    loaderChainStart,
    loaderChainEnd,
    getDependencies,
    loadLoader: (loaderObject) => loadLoader(loaderObject, compiler),
    shouldMarkExecuted: (loader) => !enableParallelism(loader),
    executeLoader: (_loader, fn, args) => isomorphoicRun(fn, args),
  });
  if (traceData) {
    JavaScriptTracer.endAsync({
      name: 'run_js_loaders',
      uuid: traceData.uuid,
      args: traceData.args,
    });
  }

  if (
    compiler.options?.cache &&
    Object.hasOwn(inputs._module, MODULE_BUILD_INFO_SYMBOL)
  ) {
    commitCustomFieldsToRust(inputs._module.buildInfo);
  }

  const dependencies = getDependencies();
  if (dependencies) {
    state.addedDependencies = dependencies.added;
    state.removedDependencies = dependencies.removed;
  }
  return { state, effects };
}
