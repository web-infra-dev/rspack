import assert from 'node:assert/strict';
import path from 'node:path';
import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

const [, , cacheRoot, message] = process.argv;
const context = path.resolve(
  import.meta.dirname,
  '../../configCases/builtin-swc-loader/swc-next-wasm-plugin',
);
const compiler = rspack({
  context,
  entry: './index.ts',
  mode: 'development',
  devtool: false,
  cache: false,
  incremental: false,
  output: { path: path.join(cacheRoot, 'out') },
  module: {
    rules: [
      {
        test: /\.ts$/,
        loader: 'builtin:swc-next-loader',
        options: {
          detectSyntax: 'auto',
          jsc: {
            experimental: {
              cacheRoot,
              plugins: [
                [
                  path.join(cacheRoot, 'plugin.wasm'),
                  {
                    severity: 'Warning',
                    message,
                    span: { start: 0, end: 5 },
                    labels: [],
                  },
                ],
              ],
            },
          },
        },
      },
    ],
  },
});
try {
  const stats = await runCompiler(compiler);
  assert.equal(stats.hasErrors(), false, stats.toString({ errors: true }));
  assert.ok(stats.toString({ warnings: true }).includes(message));
} finally {
  await closeCompiler(compiler);
}
