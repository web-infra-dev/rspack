import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';
import fs from 'node:fs/promises';

let updateIndex = -1;
const buildInputWarnings: string[] = [];

const updates = [
  'dep.js',
  'node_modules/lib/src/a.js',
  'node_modules/lib/src/b.js',
  'node_modules/lib/src/index.js',
  'node_modules/lib/package.json',
  'package.json',
];

export default defineConfig({
  context: import.meta.dirname,
  cache: {
    type: 'persistent',
    buildDependencies: [
      path.join(import.meta.dirname, 'other.config.js'),
      path.join(import.meta.dirname, 'build-input.ts'),
    ],
    snapshot: {
      immutablePaths: [path.join(import.meta.dirname, 'immutable')],
      unmanagedPaths: [path.join(import.meta.dirname, 'node_modules/lib')],
    },
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.infrastructureLog.tap(
          'TypeOnlyBuildDependencies',
          (name, type, args) => {
            if (
              name === 'rspack.cache/rspack.FileSystemInfo' &&
              type === 'warn' &&
              args[0].includes('@example/')
            ) {
              buildInputWarnings.push(args[0]);
            }
          },
        );
        compiler.hooks.beforeCompile.tapPromise(
          'Test Plugin',
          async function () {
            // Apply each change after NEXT_START flushes the previous compiler's cache.
            const index = updateIndex++;
            const update = updates[index];
            if (update === undefined) return;

            if (index === 0) {
              expect(buildInputWarnings).toEqual([
                expect.stringContaining(
                  "BuildDependencies: can't resolve @example/runtime",
                ),
              ]);
            }

            const file = path.join(import.meta.dirname, update);
            if (path.basename(file) === 'package.json') {
              const content = await fs.readFile(file, 'utf8');
              await fs.writeFile(file, content.replace('0.0.1', '0.0.2'));
            } else {
              await fs.writeFile(file, String(index));
            }
          },
        );
      },
    }),
  ],
});
