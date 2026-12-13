import { JsLoaderState } from '@rspack/binding';
import {
  pickCustomBuildInfoFields,
  replaceCustomBuildInfoFields,
} from '../../BuildInfo';
import type { Compiler } from '../../Compiler';
import type { LoaderContext } from '../../config/adapterRuleUse';
import { NormalModule } from '../../NormalModule';
import { deserializeError } from '../../util/worker/error';
import { isWasmBinding } from '../parallel';
import { type LoaderObject, wrapInitialPathInfo } from '../shared';
import { convertArgs, runSyncOrAsync } from '../utils';
import { flushWorkerLogs } from '../workerShared';
import { type HandleIncomingRequest, RequestType } from './protocol';
import { run } from './service';

export interface CreateParallelV1ExecutorOptions {
  compiler: Compiler;
  loaderContext: LoaderContext;
  loaderState: JsLoaderState;
  loaderChainStart: number;
  loaderChainEnd: number;
}

export interface ParallelV1Executor {
  shouldMarkExecuted: (loader: LoaderObject) => boolean;
  executeLoader: (
    currentLoaderObject: LoaderObject,
    fn: Function,
    args: any[],
  ) => Promise<any[]>;
}

export function createParallelV1Executor({
  compiler,
  loaderContext,
  loaderState,
  loaderChainStart,
  loaderChainEnd,
}: CreateParallelV1ExecutorOptions): ParallelV1Executor {
  // A buffer backed by WASM linear memory retains the entire backing store
  // after crossing the worker boundary, so a cached loader must stay on the
  // main thread to avoid copying the whole WASM memory through N-API.
  const isWasm = isWasmBinding();
  const enableParallelism = (
    currentLoaderObject: LoaderObject | null | undefined,
  ) => {
    if (isWasm && currentLoaderObject?.cache) return false;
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
    const compilation = compiler._lastCompilation!;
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
        // Do not pass options into worker if it is not scheduled for this span.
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
      _compiler: {
        options: {
          experiments: {
            css: compiler.options.experiments.css,
          },
        },
      },
      _compilation: {
        hash: compilation.hash,
        options: {
          output: {
            environment: compilation.outputOptions.environment,
          },
        },
        outputOptions: {
          environment: compilation.outputOptions.environment,
          hashSalt: compilation.outputOptions.hashSalt,
          hashFunction: compilation.outputOptions.hashFunction,
          hashDigest: compilation.outputOptions.hashDigest,
          hashDigestLength: compilation.outputOptions.hashDigestLength,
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
    } as Record<string, unknown>;
    Object.assign(workerLoaderContext, compiler.options.loader);
    return workerLoaderContext;
  };

  const getWorkerLoaderHandlers = (): {
    handleIncomingRequest: HandleIncomingRequest;
  } => ({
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
        case RequestType.FlushLogs: {
          flushWorkerLogs(compiler._lastCompilation!, args[0]);
          break;
        }
        case RequestType.EmitError: {
          loaderContext.emitError(deserializeError(args[0]));
          break;
        }
        case RequestType.EmitWarning: {
          loaderContext.emitWarning(deserializeError(args[0]));
          break;
        }
        case RequestType.EmitFile: {
          const [name, content, sourceMap, assetInfo] = args;
          loaderContext.emitFile(name, content, sourceMap, assetInfo);
          break;
        }
        case RequestType.EmitDiagnostic: {
          loaderContext.experiments.emitDiagnostic(args[0]);
          break;
        }
        case RequestType.SetCacheable: {
          loaderContext.cacheable(args[0]);
          break;
        }
        case RequestType.ImportModule: {
          return loaderContext.importModule(args[0], args[1]);
        }
        case RequestType.UpdateLoaderObjects: {
          const [loaderIndex, updates] = args;
          loaderContext.loaderIndex = loaderIndex;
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
          const [filename, data] = args;
          return compiler._lastCompilation!.getPath(filename, data);
        }
        case RequestType.CompilationGetPathWithInfo: {
          const [filename, data, initialInfo] = args;
          return compiler._lastCompilation!.getPathWithInfo(
            wrapInitialPathInfo(filename, initialInfo),
            data,
          );
        }
        case RequestType.CompilationGetAssetPath: {
          const [filename, data] = args;
          return compiler._lastCompilation!.getAssetPath(filename, data);
        }
        case RequestType.CompilationGetAssetPathWithInfo: {
          const [filename, data, initialInfo] = args;
          return compiler._lastCompilation!.getAssetPathWithInfo(
            wrapInitialPathInfo(filename, initialInfo),
            data,
          );
        }
        default: {
          throw new Error(`Unknown request type: ${requestType}`);
        }
      }
    },
  });

  return {
    shouldMarkExecuted: (loader) => !enableParallelism(loader),
    async executeLoader(currentLoaderObject, fn, args) {
      if (enableParallelism(currentLoaderObject)) {
        return (
          (await run(
            currentLoaderObject.request,
            {
              loaderContext: getWorkerLoaderContext(),
              loaderState,
              args,
            },
            getWorkerLoaderHandlers(),
          )) || []
        );
      }
      if (loaderState === JsLoaderState.Normal) {
        convertArgs(args, !!currentLoaderObject.raw);
      }
      return (await runSyncOrAsync(fn, loaderContext, args)) || [];
    },
  };
}
