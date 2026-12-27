import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const cases = [
  {
    name: 'main',
    description:
      'exits naturally in main thread after parallel loader builds with sync and async worker RPC',
  },
  {
    name: 'main-multi',
    description:
      'exits naturally in main thread with multiple parallel loader workers after builds',
  },
  {
    name: 'worker',
    description:
      'exits naturally in worker thread after parallel loader builds with sync and async worker RPC',
  },
  {
    name: 'worker-terminate',
    description:
      'terminates a keep-alive owner worker cleanly after parallel loader builds with multiple workers',
  },
];

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default cases.map(({ name, description }) => ({
  name,
  description,
  run() {
    const result = spawnSync(
      process.execPath,
      [fileURLToPath(new URL('./run.mjs', import.meta.url)), name],
      { encoding: 'utf8', timeout: 20_000 },
    );
    assert.ifError(result.error);
    assert.equal(result.signal, null, result.stderr);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), 'done');
  },
}));
