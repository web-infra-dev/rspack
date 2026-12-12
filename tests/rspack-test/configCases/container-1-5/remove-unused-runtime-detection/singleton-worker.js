import { parentPort } from 'worker_threads';

import('shared-singleton').then(({ default: value }) => {
  parentPort.postMessage({
    federation: Boolean(__webpack_require__.federation),
    value,
  });
});
