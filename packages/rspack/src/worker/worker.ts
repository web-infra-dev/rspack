import {
  executeSwcNextResolvePlan,
  executeSwcNextRunPass,
} from '../builtin-loader/swc-next/worker';
import { executeWorkerLoaders } from '../loader-runner/parallel-v2/worker';
import { getWorkerThreadData, subscribeWorkerTasks } from './subscribe';

const workerData = getWorkerThreadData();
const ownerThreadId = workerData?.ownerThreadId;

if (ownerThreadId !== undefined) {
  const poolId = workerData?.poolId;
  subscribeWorkerTasks(ownerThreadId, {
    Loader: ({ request }) => executeWorkerLoaders(request, poolId),
    SwcNextResolvePlan: ({ request }) => executeSwcNextResolvePlan(request),
    SwcNextRunPass: ({ request }) => executeSwcNextRunPass(request),
  });
}

// Tinypool runs a single no-op check to surface startup errors.
// Tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
