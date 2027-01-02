import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';

// After the common group wins, each remaining group must retry with CSS
// alone. Only the large JS modules leave enough JS in the entry to succeed.
const entry: Record<string, string> = {};
const modules: Record<string, string> = { 'common.js': 'export default 42;' };
for (let i = 0; i < 80; i++) {
  entry[`e${i}`] = `./e${i}`;
  modules[`m${i}.js`] =
    `export default ${i}; // ${'x'.repeat(i % 4 ? 1024 : 0)}`;
  modules[`s${i}.css`] = `.s${i} { color: blue; }`;
  modules[`e${i}.js`] = `
    import common from './common';
    import value from './m${i}';
    import './s${i}.css';
    it('keeps the JS for e${i}', () => expect(value + common).toBe(${i + 42}));
  `;
}

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry,
  output: { filename: '[name].js' },
  experiments: { css: true },
  module: {
    rules: [{ test: /\.css$/, type: 'css', generator: { exportsOnly: false } }],
  },
  optimization: {
    minimize: false,
    concatenateModules: false,
    inlineExports: false,
    sideEffects: false,
    splitChunks: {
      chunks: 'all',
      minChunks: 1,
      minSize: 0,
      minRemainingSize: { javascript: 400 },
      enforceSizeThreshold: 0,
      cacheGroups: {
        default: false,
        defaultVendors: false,
        shared: {
          test: /[\\/](?:common\.js|m\d+\.js|s\d+\.css)$/,
          reuseExistingChunk: false,
        },
      },
    },
  },
  plugins: [
    new experiments.VirtualModulesPlugin(modules),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('CheckRetry', ({ compilation }) => {
          for (const [i, name] of Object.keys(entry).entries()) {
            const group = compilation.entrypoints.get(name);
            assert.ok(group);
            const origin = group.getEntrypointChunk();
            const owner = (file: string) => {
              const chunk = group.chunks.find((chunk) =>
                Array.from(
                  compilation.chunkGraph.getChunkModulesIterable(chunk),
                ).some((module) => module.nameForCondition()?.endsWith(file)),
              );
              assert.ok(chunk, file);
              return chunk;
            };
            assert.equal(owner(`m${i}.js`), origin);
            assert.notEqual(owner('common.js'), origin);
            assert.equal(owner(`s${i}.css`) === origin, i % 4 === 0, name);
          }
        });
      },
    }),
  ],
});
