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
        compiler.hooks.compilation.tap('PersistExtraValues', (compilation) => {
          compilation.hooks.finishModules.tap(
            'PersistExtraValues',
            (modules) => {
              const nativeModule = [...modules].find((m) =>
                m.identifier().endsWith('native-extras.js'),
              );
              expect(nativeModule).toBeDefined();
              // Rust-written extras (SerializedJsValue::Json)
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

              // Small JSON, large lazy JSON (> 512 B), and JS-written Buffer values (v8.serialize)
              expect(info.plain).toEqual({ ok: true, list: [1, 'two'] });
              expect(info.largeJson).toEqual({
                payload: 'x'.repeat(1024),
                count: 1024,
              });
              expect(info.set).toEqual(new Set(['a', 'b']));
              expect(info.map).toEqual(new Map([['k', 42]]));
              expect(info.date).toEqual(new Date('2026-01-01T00:00:00.000Z'));
              expect(info.regex).toEqual(/foo/gi);
              expect(info.bytes).toEqual(new Uint8Array([1, 2, 3, 255]));
              expect(info.big).toBe(9007199254740993n);
              expect(info.circular.label).toBe('loop');
              expect(info.circular.self).toBe(info.circular);

              // JS-written JSON fallback for object containing a function
              expect(info.withMethod.keep).toBe('yes');
              if (observedBuilds > 0) {
                expect(info.withMethod).toEqual({ keep: 'yes' });
                expect(info.skippedFn).toBeUndefined();
              }

              observedBuilds += 1;
            },
          );
        });
        compiler.hooks.done.tap('PersistExtraValues', () => {
          expect(observedBuilds).toBeGreaterThan(0);
          // Loader runs only on the cold build; build 2 restores Rust-written, JS Json, and JS Buffer extras from cache.
          expect(globalRuns[RUNS_KEY]).toBe(1);
        });
      },
    }),
  ],
});
