import { JsLoaderState } from '@rspack/binding';
import { pickCustomBuildInfoFields } from '../../BuildInfo';
import type { Compiler } from '../../Compiler';
import type { LoaderContext } from '../../config/adapterRuleUse';
import { NormalModule } from '../../NormalModule';
import { IS_NODE_WASI_BINDING } from '../../util/bindingTarget';
import type { LoaderObject } from '../shared';
import { convertArgs, runSyncOrAsync } from '../utils';
import { createParallelV1Handlers } from './handlers';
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
  const enableParallelism = (
    currentLoaderObject: LoaderObject | null | undefined,
  ) => {
    if (IS_NODE_WASI_BINDING && currentLoaderObject?.cache) return false;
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
        hashFunction: compilation.outputOptions.hashFunction!,
      },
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
            // css-loader
            environment: compilation.outputOptions.environment,
          },
        },
        // css-loader
        outputOptions: {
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
    } as any;
    Object.assign(workerLoaderContext, compiler.options.loader);
    return workerLoaderContext;
  };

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
            createParallelV1Handlers(compiler, loaderContext),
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
