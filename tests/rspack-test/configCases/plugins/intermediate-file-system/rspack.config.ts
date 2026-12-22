import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';
import { memfs } from 'memfs';
import path from 'node:path';

export default defineConfig((_env, { testPath }) => {
  const idsPath = path.resolve(testPath, 'ids.json');

  return {
    mode: 'development',
    plugins: [
      definePlugin({
        apply(compiler) {
          const { fs } = memfs({
            [idsPath]: JSON.stringify({ './seed.js': 42 }),
          });
          compiler.intermediateFileSystem =
            fs as unknown as Compiler['intermediateFileSystem'];

          compiler.hooks.done.tap('CheckIntermediateFileSystem', () => {
            const ids = JSON.parse(fs.readFileSync(idsPath, 'utf8') as string);
            expect(ids['./seed.js']).toBe(42);
            expect(ids['./index.js']).toBeDefined();
          });
        },
      }),
      new rspack.experiments.ids.SyncModuleIdsPlugin({
        path: idsPath,
        mode: 'merge',
      }),
    ],
  };
});
