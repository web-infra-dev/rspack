import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const loaderA = path.join(import.meta.dirname, 'loader-a.mjs');
const loaderB = path.join(import.meta.dirname, 'loader-b.mjs');
const entries = ['./first.js', './second.js', './reorder-ok.js', './second.js'];
let step = 0;

export default defineConfig({
  cache: false,
  entry: () => entries[step],
  module: {
    rules: [
      { test: /(first|reorder-ok)\.js$/, use: [loaderA, loaderB] },
      { test: /second\.js$/, use: [loaderB] },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap('PitchReorder', (stats) => {
        const { compilation } = stats;
        if (step === 0) {
          expect(stats.hasErrors()).toBe(true);
          expect(
            compilation.fileDependencies.has(
              path.join(compiler.context, 'watched.txt'),
            ),
          ).toBe(true);
        } else {
          expect(stats.hasErrors()).toBe(false);
          expect(
            compilation.getAsset('bundle.js')!.source.source().toString(),
          ).toContain(step === 2 ? 'reordered-ok' : 'pitched-by-B');
        }
        step++;
      });
    }),
  ],
});
