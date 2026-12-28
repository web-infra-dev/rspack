import { parentPort } from 'worker_threads';

parentPort.postMessage({
  federation: Boolean(__webpack_require__.federation),
  value: 'plain',
});
