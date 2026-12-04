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

function collectSharedLoaderIds(results, maxThreads) {
  const compilerIds = new Set(results.map((result) => result.compilerThreadId));
  const loaderIds = new Set();
  for (const result of results) {
    assert.ok(result.loaderThreadIds.length >= 1);
    for (const id of result.loaderThreadIds) {
      assert.equal(
        compilerIds.has(id),
        false,
        `loader thread ${id} collided with compiler threads`,
      );
      loaderIds.add(id);
    }
  }
  assert.ok(
    loaderIds.size >= 1 && loaderIds.size <= maxThreads,
    `expected 1..${maxThreads} shared loader threads, got ${[...loaderIds].join(', ')}`,
  );
  return loaderIds;
}

export default async function run(mode) {
  const workers = [];
  const start = async (tag, maxWorkers = 2) => {
    const ready = new Promise((resolve, reject) => {
      const worker = new Worker(new URL('./worker.mjs', import.meta.url), {
        workerData: { tag, maxWorkers },
        execArgv: [],
      });
      workers.push(worker);
      const onError = (error) => reject(error);
      worker.once('error', onError);
      worker.once('message', (message) => {
        worker.off('error', onError);
        if (message?.type === 'ready') {
          resolve({ worker, result: message });
        } else {
          reject(
            new Error(`Unexpected initial message: ${JSON.stringify(message)}`),
          );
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

  let mainCompiler;
  let closeMainCompiler;
  try {
    if (mode === 'fallback-close' || mode === 'fallback-terminate') {
      const [firstHandle, secondHandle] = await Promise.all([
        start('worker-1'),
        start('worker-2'),
      ]);
      assertDisjointPools([firstHandle.result, secondHandle.result]);

      const first = firstHandle.worker;
      const second = secondHandle.worker;
      assertDisjointPools(await Promise.all([build(first), build(second)]));

      if (mode === 'fallback-terminate') {
        assert.equal(await first.terminate(), 1);
      } else {
        await close(first);
      }

      await build(second);

      const thirdHandle = await start('worker-3');
      const third = thirdHandle.worker;
      assertDisjointPools(await Promise.all([build(second), build(third)]));

      await Promise.all([close(second), close(third)]);
      return;
    }

    if (mode === 'shared-close') {
      const warnings = [];
      const origWarn = console.warn;
      console.warn = (...args) => warnings.push(args.join(' '));
      const { rspack } = await import('@rspack/core');
      console.warn = origWarn;
      assert.equal(
        warnings.some((line) => line.includes('loaded on the main thread')),
        false,
        `unexpected main-thread warning: ${warnings.join('\n')}`,
      );

      const { closeCompiler, runCompiler } = await import(
        '@rspack/test-tools/helper/lifecycle'
      );
      const { createParallelTestCompiler } = await import('./build-runner.mjs');
      const mainHarness = createParallelTestCompiler({
        rspack,
        runCompiler,
        threadId: 0,
        tag: 'main',
        maxWorkers: 2,
      });
      mainCompiler = mainHarness.compiler;
      closeMainCompiler = closeCompiler;

      const [firstHandle, secondHandle, mainInitial] = await Promise.all([
        start('worker-1', 2),
        start('worker-2', 2),
        mainHarness.build(),
      ]);
      const results = [
        firstHandle.result,
        secondHandle.result,
        mainInitial,
      ];

      const first = firstHandle.worker;
      const second = secondHandle.worker;
      results.push(
        ...(await Promise.all([
          build(first),
          build(second),
          mainHarness.build(),
        ])),
      );

      await close(first);
      results.push(await build(second));

      const thirdHandle = await start('worker-3', 2);
      const third = thirdHandle.worker;
      results.push(
        thirdHandle.result,
        ...(await Promise.all([
          build(second),
          build(third),
          mainHarness.build(),
        ])),
      );

      collectSharedLoaderIds(results, 2);
      await Promise.all([close(second), close(third)]);
      return;
    }

    if (mode === 'shared-terminate') {
      await import('@rspack/core');

      const [firstHandle, secondHandle] = await Promise.all([
        start('worker-1', 1),
        start('worker-2', 1),
      ]);
      const initialShared = collectSharedLoaderIds(
        [firstHandle.result, secondHandle.result],
        1,
      );
      const [sharedLoaderThreadId] = [...initialShared];

      const first = firstHandle.worker;
      const second = secondHandle.worker;

      const inRpc = once(first, 'message');
      first.postMessage('block-in-rpc');
      const [rpcMessage] = await inRpc;
      assert.equal(rpcMessage?.type, 'in-rpc');
      assert.equal(rpcMessage.loaderThreadId, sharedLoaderThreadId);

      assert.equal(await first.terminate(), 1);

      const thirdHandle = await start('worker-3', 1);
      const third = thirdHandle.worker;
      const recoveredResults = [
        thirdHandle.result,
        ...(await Promise.all([build(second), build(third)])),
      ];
      const recoveredShared = collectSharedLoaderIds(recoveredResults, 1);
      assert.deepEqual([...recoveredShared], [sharedLoaderThreadId]);

      await Promise.all([close(second), close(third)]);
      return;
    }

    if (mode === 'late-main-warning') {
      const firstHandle = await start('worker-1', 1);
      const first = firstHandle.worker;
      const fallbackIds = new Set(firstHandle.result.loaderThreadIds);
      assert.equal(fallbackIds.size, 1);

      const warnings = [];
      const origWarn = console.warn;
      let rspack;
      try {
        console.warn = (...args) => warnings.push(args.join(' '));
        ({ rspack } = await import('@rspack/core'));
      } finally {
        console.warn = origWarn;
      }
      assert.ok(
        warnings.some((line) =>
          line.includes(
            'loaded on the main thread after a worker thread already initialized a local parallel loader pool',
          ),
        ),
        `expected late main load warning, got: ${warnings.join('\n')}`,
      );

      const { closeCompiler, runCompiler } = await import(
        '@rspack/test-tools/helper/lifecycle'
      );
      const { createParallelTestCompiler } = await import('./build-runner.mjs');
      const mainHarness = createParallelTestCompiler({
        rspack,
        runCompiler,
        threadId: 0,
        tag: 'main',
        maxWorkers: 1,
      });
      mainCompiler = mainHarness.compiler;
      closeMainCompiler = closeCompiler;

      const secondHandle = await start('worker-2', 1);
      const second = secondHandle.worker;

      const [firstRebuilt, secondRebuilt, mainBuilt] = await Promise.all([
        build(first),
        build(second),
        mainHarness.build(),
      ]);

      for (const id of firstRebuilt.loaderThreadIds) {
        assert.ok(fallbackIds.has(id));
      }
      const sharedIds = collectSharedLoaderIds(
        [secondHandle.result, secondRebuilt, mainBuilt],
        1,
      );
      for (const id of sharedIds) {
        assert.equal(fallbackIds.has(id), false);
      }

      await Promise.all([close(first), close(second)]);
      return;
    }

    throw new Error(`Unsupported mode: ${mode}`);
  } finally {
    if (mainCompiler && closeMainCompiler) {
      await closeMainCompiler(mainCompiler);
    }
    await Promise.all(workers.map((worker) => worker.terminate()));
  }
}
