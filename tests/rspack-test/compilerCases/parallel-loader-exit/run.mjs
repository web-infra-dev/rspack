import assert from 'node:assert/strict';
import { once } from 'node:events';
import path from 'node:path';
import { isMainThread, parentPort, Worker } from 'node:worker_threads';
import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';
import { createFsFromVolume, Volume } from 'memfs';

const mode = process.argv[2];
const multiWorker = mode === 'main-multi' || mode === 'worker-terminate';

process.env.RSPACK_LOADER_WORKER_THREADS = multiWorker ? '2' : '1';

async function buildOnce() {
  const volume = new Volume();
  const compiler = rspack({
    context: import.meta.dirname,
    mode: 'none',
    cache: false,
    entry: './entry.js',
    output: {
      path: path.join(import.meta.dirname, 'dist'),
      filename: 'main.js',
    },
    module: {
      rules: [
        {
          test: /entry\.js$/,
          use: [{ loader: './loader.mjs', parallel: true, options: {} }],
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
    assert.equal(stats.compilation.warnings.length, 1);
    const output = volume.readFileSync(
      path.join(import.meta.dirname, 'dist/result.json'),
      'utf8',
    );
    return JSON.parse(output);
  } finally {
    await closeCompiler(compiler);
  }
}

async function runBuilds() {
  const first = await buildOnce();
  assert.equal(first.isMainThread, false);
  assert.equal(first.path, 'main.js');

  // Reuse the worker pool across sequential builds.
  const second = await buildOnce();
  assert.equal(second.isMainThread, false);
  if (!multiWorker) {
    assert.equal(second.threadId, first.threadId);
  }
  assert.equal(second.path, 'main.js');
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
