import assert from 'node:assert/strict';
import path from 'node:path';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

const workerPath = path.join(import.meta.dirname, 'worker.js');
const threads = { numWorkers: 1 };
const options = {
  mode: 'development',
  context: import.meta.dirname,
  entry: './entry.js',
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'should end the workers of a closed compiler only',
  options: () => options,
  async build(_context, compiler) {
    const sibling = rspack(options);
    const unused = rspack(options);
    const inline = compiler.worker(workerPath);
    const threaded = compiler.worker(workerPath, threads);
    const siblingThreaded = sibling.worker(workerPath, threads);

    await runCompiler(compiler);
    assert.equal(await inline.run('add', 1, 2), 3);
    assert.equal(await threaded.run('add', 1, 2), 3);

    await closeCompiler(compiler);
    await assert.rejects(inline.run('add', 1, 2), /The worker pool is ending/);
    assert.equal(compiler.worker(workerPath), inline);
    assert.equal(compiler.worker(workerPath, threads), threaded);
    assert.throws(
      () => compiler.worker(path.join(import.meta.dirname, 'entry.js')),
      /cannot create a worker after compiler\.close\(\)/,
    );

    assert.equal(await siblingThreaded.run('add', 1, 2), 3);
    const running = siblingThreaded.run('wait', 100);
    const queued = assert.rejects(
      siblingThreaded.run('wait', 100),
      /The worker pool is ending/,
    );
    await closeCompiler(sibling);
    assert.equal(await running, 'done');
    await queued;
    await assert.rejects(
      siblingThreaded.run('add', 1, 2),
      /The worker pool is ending/,
    );

    await closeCompiler(unused);
    assert.throws(
      () => unused.worker(workerPath),
      /cannot create a worker after compiler\.close\(\)/,
    );
  },
};
