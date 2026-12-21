import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default ['main', 'worker'].map((mode) => ({
  name: mode,
  description: `exits naturally in ${mode} thread after parallel loader builds with sync and async worker RPC`,
  run() {
    const result = spawnSync(
      process.execPath,
      [fileURLToPath(new URL('./run.mjs', import.meta.url)), mode],
      { encoding: 'utf8', timeout: 20_000 },
    );
    assert.ifError(result.error);
    assert.equal(result.signal, null, result.stderr);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), 'done');
  },
}));
