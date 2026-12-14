import fs from 'node:fs/promises';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

const pluginName = 'MissingUnderRegularFileCacheTest';
// Pin fixture mtimes before builds so safe-time checks allow timestamp hits.
const fixtureTime = new Date('2000-01-01T00:00:00Z');
let compilerIndex = 0;

export default defineConfig({
  mode: 'development',
  module: {
    rules: [
      {
        test: /input\.js$/,
        loader: './loader.mjs',
      },
    ],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const generation = compilerIndex++;
        const parentPath = path.join(compiler.context, 'parent');
        const missingPath = path.join(parentPath, 'missing.js');

        compiler.hooks.beforeRun.tapPromise(pluginName, async () => {
          if (generation === 0) {
            await fs.utimes(
              path.join(compiler.context, 'index.js'),
              fixtureTime,
              fixtureTime,
            );
            await fs.utimes(
              path.join(compiler.context, 'input.js'),
              fixtureTime,
              fixtureTime,
            );
            await fs.writeFile(parentPath, 'regular file\n');
          } else if (generation === 2) {
            await fs.rm(parentPath, { force: true });
            await fs.mkdir(parentPath);
            await fs.writeFile(missingPath, 'present\n');
          } else if (generation === 3) {
            await fs.rm(parentPath, { recursive: true, force: true });
            await fs.writeFile(parentPath, 'regular file\n');
          }
        });

        let built = 0;
        let restored = 0;
        compiler.hooks.compilation.tap(pluginName, (compilation) => {
          const isInput = (module: unknown) =>
            module instanceof NormalModule &&
            Boolean(module.resource) &&
            path.basename(module.resource!) === 'input.js';

          compilation.hooks.buildModule.tap(pluginName, (module) => {
            if (isInput(module)) built++;
          });
          compilation.hooks.stillValidModule.tap(pluginName, (module) => {
            if (isInput(module)) restored++;
          });
        });

        compiler.hooks.done.tap(pluginName, () => {
          if (generation === 1) {
            expect(built).toBe(0);
            expect(restored).toBe(1);
          } else {
            expect(built).toBe(1);
            expect(restored).toBe(0);
          }
        });
      },
    }),
  ],
});
