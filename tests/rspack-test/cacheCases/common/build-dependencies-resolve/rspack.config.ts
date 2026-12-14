import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';
import fs from 'node:fs/promises';

let index = -1;
let content = 0;
const buildInputWarnings: string[] = [];

const buildDependency = path.join(import.meta.dirname, 'other.config.js');
const libFileA = path.join(import.meta.dirname, 'node_modules/lib/src/a.js');
const libFileB = path.join(import.meta.dirname, 'node_modules/lib/src/b.js');
const libFileIndex = path.join(
  import.meta.dirname,
  'node_modules/lib/src/index.js',
);
const libPackageJson = path.join(
  import.meta.dirname,
  'node_modules/lib/package.json',
);
const projectDep = path.join(import.meta.dirname, 'dep.js');
const projectPackageJson = path.join(import.meta.dirname, 'package.json');

export default defineConfig({
  context: import.meta.dirname,
  cache: {
    type: 'persistent',
    buildDependencies: [
      buildDependency,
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
            // NEXT_START closes the previous compiler and flushes its cache
            // before this hook runs. Keep the initial build unchanged.
            if (index === -1) {
              index++;
              return;
            }
            if (index === 0) {
              expect(buildInputWarnings).toEqual([
                expect.stringContaining(
                  "BuildDependencies: can't resolve @example/runtime",
                ),
              ]);
              await fs.writeFile(projectDep, String(content));
            } else if (index === 1) {
              await fs.writeFile(libFileA, String(content));
            } else if (index === 2) {
              await fs.writeFile(libFileB, String(content));
            } else if (index === 3) {
              await fs.writeFile(libFileIndex, String(content));
            } else if (index === 4) {
              const content = await fs.readFile(libPackageJson);
              await fs.writeFile(
                libPackageJson,
                content.toString().replace('0.0.1', '0.0.2'),
              );
            } else if (index === 5) {
              const content = await fs.readFile(projectPackageJson);
              await fs.writeFile(
                projectPackageJson,
                content.toString().replace('0.0.1', '0.0.2'),
              );
            }
            index++;
            content++;
          },
        );
      },
    }),
  ],
});
