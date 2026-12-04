import assert from 'node:assert/strict';
import { once } from 'node:events';
import { Worker } from 'node:worker_threads';

function assertDisjointPools(results) {
  const seenLoaders = new Set();
  const compilerIds = new Set(results.map((result) => result.compilerThreadId));
  for (const result of results) {
    assert.ok(result.loaderThreadIds.length >= 1);
    for (const id of result.loaderThreadIds) {
      assert.equal(
        compilerIds.has(id),
        false,
        `loader thread ${id} collided with compiler threads`,
      );
      assert.equal(
        seenLoaders.has(id),
        false,
        `loader thread ${id} shared across compiler workers`,
      );
      seenLoaders.add(id);
    }
  }
}

export default async function run(mode) {
  const workers = [];
  const start = async (tag) => {
    const ready = new Promise((resolve, reject) => {
      const worker = new Worker(new URL('./worker.mjs', import.meta.url), {
        workerData: { tag },
        execArgv: [],
      });
      workers.push(worker);
      worker.once('error', reject);
      worker.once('message', (message) => {
        if (message?.type === 'ready') {
          resolve({ worker, result: message });
        } else {
          reject(new Error(`Unexpected initial message: ${JSON.stringify(message)}`));
        }
      });
    });
    return await ready;
  };
  const build = async (worker) => {
    const built = once(worker, 'message');
    worker.postMessage('build');
    const [message] = await built;
    assert.equal(message?.type, 'built');
    return message;
  };
  const close = async (worker) => {
    const exited = once(worker, 'exit');
    worker.postMessage('close');
    assert.deepEqual(await exited, [0]);
  };

  try {
    const [firstHandle, secondHandle] = await Promise.all([
      start('worker-1'),
      start('worker-2'),
    ]);
    assertDisjointPools([firstHandle.result, secondHandle.result]);

    const first = firstHandle.worker;
    const second = secondHandle.worker;
    assertDisjointPools(await Promise.all([build(first), build(second)]));

    if (mode === 'terminate') {
      assert.equal(await first.terminate(), 1);
    } else {
      await close(first);
    }

    await build(second);

    const thirdHandle = await start('worker-3');
    const third = thirdHandle.worker;
    assertDisjointPools([
      ...(await Promise.all([build(second), build(third)])),
    ]);

    await Promise.all([close(second), close(third)]);
  } finally {
    await Promise.all(workers.map((worker) => worker.terminate()));
  }
}
