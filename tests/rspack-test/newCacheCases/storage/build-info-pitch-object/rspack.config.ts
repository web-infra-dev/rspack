import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const RUNS_KEY = Symbol.for('rspack.test.build-info-pitch-object.runs');
const globalRuns = globalThis as unknown as Record<PropertyKey, number>;
globalRuns[RUNS_KEY] = 0;

let observedBuilds = 0;

export default defineConfig({
  context: import.meta.dirname,
  entry: './index.js',
  cache: { type: 'persistent' },
  module: {
    rules: [
      {
        test: /\.js$/,
        use: [
          {
            loader: path.join(import.meta.dirname, 'pitch-loader.mjs'),
          },
        ],
      },
    ],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap(
          'PersistPitchBuildInfo',
          (compilation) => {
            compilation.hooks.finishModules.tap(
              'PersistPitchBuildInfo',
              (modules) => {
                const entryModule = [...modules].find((m) =>
                  m.identifier().endsWith('index.js'),
                );
                expect(entryModule).toBeDefined();
                expect(entryModule!.buildInfo.custom).toEqual({
                  status: 'normal',
                });
                observedBuilds += 1;
              },
            );
          },
        );
        compiler.hooks.done.tap('PersistPitchBuildInfo', () => {
          expect(observedBuilds).toBeGreaterThan(0);
          // Loader runs only on the cold build; build 2 restores from persistent cache.
          expect(globalRuns[RUNS_KEY]).toBe(1);
        });
      },
    }),
  ],
});
