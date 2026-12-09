import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

export default defineConfig(() => {
  let resolvedCount = 0;

  return {
    entry: './index.js',
    externals: [
      ({ context, request, getResolve }, callback) => {
        if (context !== 'data:text/') {
          return callback();
        }
        const resolver = getResolve?.();
        if (!resolver) {
          return callback(new Error('Expected getResolve to be defined'));
        }
        resolver(context, request!, (err, resolved) => {
          if (err) {
            return callback(err);
          }
          resolvedCount += 1;
          expect(resolved).toBe(
            path.resolve(import.meta.dirname, './target.js'),
          );
          return callback();
        });
      },
    ],
    plugins: [
      {
        apply(compiler: Compiler) {
          compiler.hooks.done.tap('AssertDataUriExternalResolve', () => {
            expect(resolvedCount).toBeGreaterThan(0);
          });
        },
      },
    ],
  };
});
