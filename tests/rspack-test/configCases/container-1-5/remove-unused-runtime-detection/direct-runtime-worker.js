import { parentPort } from 'worker_threads';
import { loadRemote } from '@module-federation/runtime';

parentPort.postMessage({
  federation: Boolean(__webpack_require__.federation),
  hasLoadRemote: typeof loadRemote === 'function',
});
