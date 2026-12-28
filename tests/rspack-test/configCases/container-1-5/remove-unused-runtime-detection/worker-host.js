import { Worker } from 'worker_threads';

async function receive(worker) {
  try {
    return await new Promise((resolve, reject) => {
      worker.on('message', resolve);
      worker.on('error', reject);
    });
  } finally {
    await worker.terminate();
  }
}

it('should apply detection rules independently to workers', async () => {
  expect(__webpack_require__.federation).toBeUndefined();
  expect(
    await receive(
      new Worker(new URL('./plain-worker.js', import.meta.url), {
        name: 'plain-worker',
      }),
    ),
  ).toEqual({ federation: false, value: 'plain' });

  expect(
    await receive(
      new Worker(new URL('./singleton-worker.js', import.meta.url), {
        name: 'singleton-worker',
      }),
    ),
  ).toEqual({ federation: false, value: 'singleton-shared-value' });

  expect(
    await receive(
      new Worker(new URL('./direct-runtime-worker.js', import.meta.url), {
        name: 'direct-runtime-worker',
      }),
    ),
  ).toEqual({ federation: true, hasLoadRemote: true });

  // Reference no-fallback worker so it is compiled and verified by processAssets.
  if (Math.random() < 0) {
    new Worker(new URL('./no-fallback-worker.js', import.meta.url), {
      name: 'no-fallback-worker',
    });
  }
});
