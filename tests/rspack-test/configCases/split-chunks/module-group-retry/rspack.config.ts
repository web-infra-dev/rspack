import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';

// The shared module wins first. Each remaining JS + CSS group must put
// its CSS back in the queue because moving the JS would leave a tiny entry.
const count = 36;
const entry: Record<string, string> = {};
const modules: Record<string, string> = { 'shared.js': 'export default 42;' };
for (let i = 0; i < count; i++) {
  entry[`entry${i}`] = `./entry${i}`;
  modules[`entry${i}.js`] = `
    import value from './shared';
    import text from './piece${i}';
    import './style${i}.css';
    it('keeps the local module', () => {
      expect(value).toBe(42);
      expect(text.length).toBe(500);
    });
  `;
  modules[`piece${i}.js`] = `export default "${'x'.repeat(500)}";`;
  modules[`style${i}.css`] = `.style${i} { color: blue; }`;
}

export default defineConfig({
  mode: 'production',
  target: 'web',
  entry,
  experiments: { css: true },
  output: { filename: '[name].js' },
  module: { rules: [{ test: /\.css$/, type: 'css' }] },
  optimization: {
    minimize: false,
    concatenateModules: false,
    inlineExports: false,
    sideEffects: false,
    splitChunks: {
      chunks: 'all',
      usedExports: false,
      dedupDepth: 0,
      minChunks: 1,
      minSize: 0,
      minRemainingSize: { javascript: 500 },
      cacheGroups: {
        default: false,
        defaultVendors: false,
        mixed: { test: /[\\/](shared\.js|piece\d+\.js|style\d+\.css)$/ },
      },
    },
  },
  plugins: [
    new experiments.VirtualModulesPlugin(modules),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('CheckRetriedGroups', ({ compilation }) => {
          for (const [name, group] of compilation.entrypoints) {
            const chunks = group.chunks;
            assert.equal(chunks.length, 3, name);
            const css = chunks.filter((chunk) =>
              Array.from(chunk.files).some((file) => file.endsWith('.css')),
            );
            assert.equal(css.length, 1, name);
            assert.equal(css[0].name, undefined);
            assert.equal(css[0].files.size, 1);
          }
        });
      },
    }),
  ],
});
