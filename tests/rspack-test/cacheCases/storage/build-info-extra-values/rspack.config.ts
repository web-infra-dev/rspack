import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';

const { RslibPlugin } = experiments;

const RUNS_KEY = Symbol.for('rspack.test.build-info-extra-values.runs');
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
        test: /js-extras\.js$/,
        use: [
          {
            loader: path.join(import.meta.dirname, 'extras-loader.mjs'),
          },
        ],
      },
    ],
  },
  plugins: [
    new RslibPlugin(),
    definePlugin({
      apply(compiler) {
        let observedBeforeCompilation = observedBuilds;
        compiler.hooks.compilation.tap('PersistExtraValues', (compilation) => {
          observedBeforeCompilation = observedBuilds;
          compilation.hooks.finishModules.tap(
            'PersistExtraValues',
            (modules) => {
              const nativeModule = [...modules].find((m) =>
                m.identifier().endsWith('native-extras.js'),
              );
              expect(nativeModule).toBeDefined();
              // Rust-written JSON extras
              expect(nativeModule!.buildInfo.hashbang).toBe(
                '#!/usr/bin/env node',
              );
              expect(nativeModule!.buildInfo.react_directives).toEqual([
                '"use client"',
              ]);

              const jsModule = [...modules].find((m) =>
                m.identifier().endsWith('js-extras.js'),
              );
              expect(jsModule).toBeDefined();
              const info = jsModule!.buildInfo;

              // JSON extras preserved faithfully across persistent cache restarts
              expect(info.plain).toEqual({ ok: true, list: [1, 'two'] });
              expect(typeof info.largeNumber).toBe('number');
              expect(info.largeNumber).toBe(2 ** 53);
              expect(info.exactFloat).toBe(1.5777777777770001);
              expect(info.loneSurrogate).toBe('😀'.slice(0, 1));
              expect(info.largeJson).toEqual({
                payload: 'x'.repeat(1024),
                count: 1024,
              });

              // Partial JSON metadata preserved; non-JSON-only fields are not persisted as V8 buffers
              expect(info.withUndefined.keep).toBe('yes');
              expect(info.withMethod.keep).toBe('yes');
              if (observedBuilds > 0) {
                expect(info.withUndefined).toEqual({ keep: 'yes' });
                expect(info.withMethod).toEqual({ keep: 'yes' });
                expect(info.big).toBeUndefined();
                expect(info.circular).toBeUndefined();
                expect(info.skippedFn).toBeUndefined();
              }

              observedBuilds += 1;
            },
          );
        });
        compiler.hooks.done.tap('PersistExtraValues', () => {
          expect(observedBuilds).toBe(observedBeforeCompilation + 1);
          // Loader runs only on the cold build; build 2 restores Rust-written and JS JSON extras from cache.
          expect(globalRuns[RUNS_KEY]).toBe(1);
        });
      },
    }),
  ],
});
