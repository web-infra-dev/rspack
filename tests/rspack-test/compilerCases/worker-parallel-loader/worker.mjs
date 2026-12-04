import assert from 'node:assert/strict';
import { once } from 'node:events';
import { parentPort, threadId, workerData } from 'node:worker_threads';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';
import { createParallelTestCompiler } from './build-runner.mjs';

const { tag, maxWorkers = 2 } = workerData;
let blockNextRpc = false;

const { compiler, build } = createParallelTestCompiler({
  rspack,
  runCompiler,
  threadId,
  tag,
  maxWorkers,
  shouldBlockRpc: () => blockNextRpc,
  onBlockRpc(loaderThreadId) {
    parentPort.postMessage({ type: 'in-rpc', loaderThreadId });
  },
});

// Keep a listener installed while builds run: once() removes its own listener,
// and native callbacks alone do not keep the worker event loop alive.
parentPort.on('message', () => {});
try {
  const initial = await build();
  parentPort.postMessage({ type: 'ready', ...initial });
  for (;;) {
    const [command] = await once(parentPort, 'message');
    if (command === 'close') break;
    if (command === 'block-in-rpc') {
      blockNextRpc = true;
      void build().catch(() => {});
      // Stay open until terminated by parent while blocked in ObjectBridge RPC.
      await new Promise(() => {});
    }
    assert.equal(command, 'build');
    const rebuilt = await build();
    parentPort.postMessage({ type: 'built', ...rebuilt });
  }
} finally {
  await closeCompiler(compiler);
  parentPort.close();
}
