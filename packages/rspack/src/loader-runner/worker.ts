import { threadId, type MessagePort } from 'node:worker_threads';
import {
  beginJsTaskImport,
  endJsTaskImport,
  getJsTaskSubscription,
  registerJsTaskRunner,
  revokeWorkerModule,
  type JsLoaderContext,
  type JsResolver,
  type RawResolveOptionsWithDependencyType,
} from '@rspack/binding';
import { runLoaders } from '.';
import { getRawResolve } from '../config/adapter';
import { Resolver } from '../Resolver';
import { createWorkerModule } from './workerModule';
import {
  clearWorkerLoaderReferences,
  createStrictWorkerCompiler,
  getWorkerLoaderContext,
  setLoaderObjectBridge,
  setWorkerImportScheduler,
} from './service';

const activeBridgeTasks = new Map<number, number>();

async function executeLoader(
  context: JsLoaderContext,
  compilerId: number,
  taskCompilerThreadId: number,
  getResolver?: (options: RawResolveOptionsWithDependencyType) => JsResolver,
): Promise<JsLoaderContext> {
  const nativeModule = context._module;
  const usesObjectBridge = !getResolver;
  const currentBridgeTasks = usesObjectBridge
    ? (activeBridgeTasks.get(taskCompilerThreadId) ?? 0) + 1
    : 0;
  if (usesObjectBridge) {
    activeBridgeTasks.set(taskCompilerThreadId, currentBridgeTasks);
  }
  let module: ReturnType<typeof createWorkerModule> | undefined;
  try {
    const main = usesObjectBridge
      ? await getWorkerLoaderContext(compilerId, taskCompilerThreadId, context)
      : undefined;
    const workerModule = createWorkerModule(nativeModule!, main);
    module = workerModule;
    return await runLoaders(
      main?.compiler ?? createStrictWorkerCompiler(compilerId),
      context,
      workerModule.module,
      getResolver
        ? {
            getResolver(options = {}) {
              const { dependencyType, resolveToContext, ...resolve } = options;
              return new Resolver(
                getResolver({
                  ...getRawResolve(resolve),
                  dependencyType,
                  resolveToContext,
                }),
              );
            },
          }
        : undefined,
    ).finally(workerModule.commitBuildInfo);
  } finally {
    module?.dispose();
    if (nativeModule) revokeWorkerModule(nativeModule);
    if (usesObjectBridge) {
      const remaining = (activeBridgeTasks.get(taskCompilerThreadId) ?? 1) - 1;
      if (remaining <= 0) {
        activeBridgeTasks.delete(taskCompilerThreadId);
        clearWorkerLoaderReferences(taskCompilerThreadId);
      } else {
        activeBridgeTasks.set(taskCompilerThreadId, remaining);
      }
    }
  }
}

// An import may recursively build another parallel module on this worker.
function beginImport(): () => void {
  const permit = beginJsTaskImport();
  return () => endJsTaskImport(permit);
}

let initialized = false;

// Tinypool runs only this startup handshake. Loader tasks arrive through MPMC.
export default async function initialize({
  port,
  control,
  parentThreadId,
}: {
  port: MessagePort;
  control: MessagePort;
  parentThreadId: number;
}): Promise<void> {
  const reused = initialized;
  if (!reused) {
    setLoaderObjectBridge(port, threadId, parentThreadId);
    setWorkerImportScheduler(beginImport);
    registerJsTaskRunner((task) => {
      switch (task.type) {
        case 'loader':
          return executeLoader(
            task.context,
            task.compilerId,
            task.compilerThreadId,
            task.getResolver,
          );
      }
    }, threadId);
    initialized = true;
  } else {
    port.close();
  }
  await new Promise<void>((resolve) => {
    control.on('message', ({ type, id }: { type: string; id?: number }) => {
      if (type === 'initialized') {
        if (reused) control.close();
        else control.unref();
        resolve();
        return;
      }
      if (type === 'subscribe') {
        try {
          getJsTaskSubscription();
          control.postMessage({ id });
        } catch (error) {
          control.postMessage({ id, error: String(error) });
        }
      }
    });
    control.postMessage({ threadId });
  });
}
