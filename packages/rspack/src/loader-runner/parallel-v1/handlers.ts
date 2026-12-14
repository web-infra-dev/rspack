import {
  pickCustomBuildInfoFields,
  replaceCustomBuildInfoFields,
} from '../../BuildInfo';
import type { Compilation } from '../../Compilation';
import type { Compiler } from '../../Compiler';
import type { LoaderContext } from '../../config/adapterRuleUse';
import { LOG_SYMBOL } from '../../logging/Logger';
import { deserializeError } from '../../util/worker/error';
import type { WorkerError } from '../../util/worker/types';
import { wrapInitialPathInfo } from '../shared';
import {
  type HandleIncomingRequest,
  RequestType,
  type WorkerLogEntry,
} from './protocol';

function flushWorkerLogs(
  compilation: Compilation,
  logs: WorkerLogEntry[],
): void {
  let lastName: string | undefined;
  let lastLogger: ReturnType<Compilation['getLogger']> | undefined;
  for (const { name, type, args: logArgs } of logs) {
    if (name !== lastName) {
      lastName = name;
      lastLogger = compilation.getLogger(name);
    }
    lastLogger![LOG_SYMBOL](type, logArgs);
  }
}

function deserializeEmittedError(workerError: WorkerError): WorkerError {
  const error = deserializeError(workerError);
  error.stack = workerError.stack;
  return error;
}

export function createParallelV1Handlers(
  compiler: Compiler,
  loaderContext: LoaderContext,
): { handleIncomingRequest: HandleIncomingRequest } {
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
        case RequestType.FlushLogs: {
          flushWorkerLogs(compiler._lastCompilation!, args[0]);
          break;
        }
        case RequestType.EmitError: {
          loaderContext.emitError(deserializeEmittedError(args[0]));
          break;
        }
        case RequestType.EmitWarning: {
          loaderContext.emitWarning(deserializeEmittedError(args[0]));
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
  };
}
