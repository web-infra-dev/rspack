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

      compiler.hooks.compilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tapPromise(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          async () => {
            const worker = compiler.worker(workerPath, { numWorkers: 0 });
            const getError = (promise: Promise<unknown>) =>
              promise.then(
                () => undefined,
                (error: Error) => error,
              );
            const fn = () => {};
            const error = new RangeError('out of range');
            const missing = await getError(worker.run('missing'));

            compilation.emitAsset(
              'results.json',
              new sources.RawSource(
                JSON.stringify({
                  isMainThread: await worker.run('isMainThread'),
                  sameFunction: (await worker.run('echo', fn)) === fn,
                  sameError:
                    (await getError(worker.run('fail', error))) === error,
                  missing:
                    missing?.message ===
                    `${workerPath} has no export named missing`,
                }),
              ),
            );
          },
        );
      });
    }),
  ],
});
