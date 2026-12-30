import { executeWorkerLoaders } from '../loader-runner/parallel-v2/worker';
import { executeWorkerCall } from './call';
import { getWorkerThreadData, subscribeWorkerTasks } from './subscribe';

const workerData = getWorkerThreadData();
const ownerThreadId = workerData?.ownerThreadId;

if (ownerThreadId !== undefined) {
  const poolId = workerData?.poolId;
  subscribeWorkerTasks(ownerThreadId, {
    Loader: ({ request }) => executeWorkerLoaders(request, poolId),
    Call: ({ request }) => executeWorkerCall(request),
  });
}

// Tinypool runs a single no-op check to surface startup errors.
// Tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
