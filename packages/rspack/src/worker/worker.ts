import { executeWorkerLoaders } from '../loader-runner/parallel-v2/worker';
import {
  getWorkerThreadData,
  subscribeWorkerTasks,
  WorkerTaskRegistry,
} from './subscribe';

const workerData = getWorkerThreadData();
const ownerThreadId = workerData?.ownerThreadId;

if (ownerThreadId !== undefined) {
  const registry = new WorkerTaskRegistry();
  registry.register('Loader', ({ request }) =>
    executeWorkerLoaders(request, workerData?.poolId),
  );
  subscribeWorkerTasks(ownerThreadId, registry);
}

// Tinypool runs a single no-op check to surface startup errors.
// Tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
