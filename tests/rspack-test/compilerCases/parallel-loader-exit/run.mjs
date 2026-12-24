import assert from 'node:assert/strict';
import { once } from 'node:events';
import path from 'node:path';
import {
  BroadcastChannel,
  isMainThread,
  parentPort,
  threadId,
  Worker,
} from 'node:worker_threads';
import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';
import { createFsFromVolume, Volume } from 'memfs';

const mode = process.argv[2];
const multiWorker = mode === 'main-multi' || mode === 'worker-terminate';

process.env.RSPACK_LOADER_WORKER_THREADS = multiWorker ? '2' : '1';

let buildSeq = 0;

async function buildOnce() {
  const volume = new Volume();
  let barrier;
  let barrierChannel;
  if (multiWorker) {
    barrierChannel = `parallel-loader-exit-${process.pid}-${threadId}-${++buildSeq}`;
    barrier = new BroadcastChannel(barrierChannel);
    const arrivedWorkers = new Set();
    let released = false;
    barrier.onmessage = ({ data }) => {
      if (!released && data?.type === 'arrive') {
        arrivedWorkers.add(data.threadId);
        if (arrivedWorkers.size >= 2) {
          released = true;
          barrier.postMessage({ type: 'release' });
        }
      }
    };
  }

  const compiler = rspack({
    context: import.meta.dirname,
    mode: 'none',
    cache: false,
    entry: multiWorker
      ? { a: './entry.js?a', b: './entry.js?b' }
      : './entry.js',
    output: {
      path: path.join(import.meta.dirname, 'dist'),
      filename: multiWorker ? '[name].js' : 'main.js',
    },
    module: {
      rules: [
        {
          test: /entry\.js$/,
          use: [
            {
              loader: './loader.mjs',
              parallel: true,
              options: barrierChannel ? { barrierChannel } : {},
            },
          ],
        },
      ],
    },
  });
  compiler.outputFileSystem = createFsFromVolume(volume);

  try {
    const stats = await runCompiler(compiler);
    assert.equal(
      stats.hasErrors(),
      false,
      stats.toString({ all: false, errors: true }),
    );
    assert.equal(stats.compilation.warnings.length, multiWorker ? 2 : 1);
    const files = multiWorker
      ? ['dist/result-a.json', 'dist/result-b.json']
      : ['dist/result.json'];
    return files.map((file) =>
      JSON.parse(volume.readFileSync(path.join(import.meta.dirname, file), 'utf8')),
    );
  } finally {
    barrier?.close();
    await closeCompiler(compiler);
  }
}

function assertBuildResults(results) {
  for (const result of results) {
    assert.equal(result.isMainThread, false);
    assert.equal(result.path, 'main.js');
  }
  const threadIds = new Set(results.map((result) => result.threadId));
  assert.equal(threadIds.size, multiWorker ? 2 : 1);
  return [...threadIds].sort((a, b) => a - b);
}

async function runBuilds() {
  const firstThreadIds = assertBuildResults(await buildOnce());

  // Reuse the worker pool across sequential builds.
  const secondThreadIds = assertBuildResults(await buildOnce());
  assert.deepEqual(secondThreadIds, firstThreadIds);
}

if (isMainThread && mode === 'worker') {
  const worker = new Worker(new URL(import.meta.url), { argv: [mode] });
  worker.on('error', (error) => {
    throw error;
  });
  const [exitCode] = await once(worker, 'exit');
  assert.equal(exitCode, 0);
  process.stdout.write('done\n');
} else if (isMainThread && mode === 'worker-terminate') {
  const worker = new Worker(new URL(import.meta.url), { argv: [mode] });
  worker.on('error', (error) => {
    throw error;
  });
  const [message] = await once(worker, 'message');
  assert.equal(message, 'ready');
  const exitCode = await worker.terminate();
  assert.equal(exitCode, 1);
  process.stdout.write('done\n');
} else {
  await runBuilds();
  if (!isMainThread && mode === 'worker-terminate') {
    // Keep the owner worker alive (like a test runner worker) until the parent
    // calls `worker.terminate()`. Node tears down nested loader workers without
    // firing `process.on('exit')` inside this worker.
    setInterval(() => {}, 10_000);
    parentPort?.postMessage('ready');
  } else if (isMainThread) {
    process.stdout.write('done\n');
  }
}
