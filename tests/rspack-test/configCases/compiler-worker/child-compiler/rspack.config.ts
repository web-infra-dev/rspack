import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  target: 'node',
  node: {
    __dirname: false,
  },
  plugins: [
    definePlugin((compiler) => {
      const { Compilation, sources } = compiler.rspack;

      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tapPromise(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          async () => {
            const child = compilation.createChildCompiler('child', {}, []);
            const worker = child.worker(workerPath);

            compilation.emitAsset(
              'results.json',
              new sources.RawSource(
                JSON.stringify({
                  isChild: child.isChild(),
                  sameWorker: compiler.worker(workerPath) === worker,
                  sum: await worker.run('add', 1, 2),
                }),
              ),
            );
          },
        );
      });
    }),
  ],
});
