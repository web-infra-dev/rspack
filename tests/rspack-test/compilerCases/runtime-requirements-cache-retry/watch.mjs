import assert from 'node:assert/strict';
import path from 'node:path';
import { experiments, rspack } from '@rspack/core';
import { createFsFromVolume, Volume } from 'memfs';

await experiments.globalTrace.register(
  'off,rspack_plugin_esm_library=trace',
  'logger',
  'stdout',
);
const compiler = rspack({
  mode: 'development',
  context: path.resolve(import.meta.dirname, '../../fixtures/esm'),
  entry: './a.js',
  devtool: false,
  cache: true,
  incremental: false,
  output: { module: true, library: { type: 'modern-module' } },
});
compiler.outputFileSystem = createFsFromVolume(new Volume());

let build = 0;
compiler.hooks.make.tap('FailOnce', () => {
  if (++build === 2) throw new Error('make failed');
});

try {
  await new Promise((resolve, reject) => {
    const watching = compiler.watch({}, (error, stats) => {
      try {
        if (build === 2) {
          assert.match(error?.message, /make failed/);
        } else {
          assert.ifError(error);
          assert.ok(
            !stats.hasErrors(),
            stats.toString({ all: false, errors: true }),
          );
        }
        if (build === 4) resolve();
        else setImmediate(() => watching.invalidate());
      } catch (err) {
        reject(err);
      }
    });
  });
} finally {
  await new Promise((resolve, reject) => {
    compiler.close((error) => (error ? reject(error) : resolve()));
  });
  await experiments.globalTrace.cleanup();
}
