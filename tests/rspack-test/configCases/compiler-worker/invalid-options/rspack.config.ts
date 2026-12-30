import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const workerPath = path.join(import.meta.dirname, 'worker.js');

async function getError(run: () => unknown): Promise<string> {
  try {
    await run();
  } catch (error) {
    return String(error);
  }
  throw new Error('Expected an error');
}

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
            const getOptionsError = (options: any) =>
              getError(() => compiler.worker(workerPath, options));
            const getRunError = (method: any, ...args: any[]) =>
              getError(() => compiler.worker(workerPath).run(method, ...args));

            const results = {
              relativePath: await getError(() =>
                compiler.worker('./worker.js'),
              ),
              negative: await getOptionsError({ numWorkers: -1 }),
              notANumber: await getOptionsError({ numWorkers: Number.NaN }),
              string: await getOptionsError({ numWorkers: '2' }),
              nullOptions: await getOptionsError(null),
              computeWorkerKey: await getOptionsError({
                computeWorkerKey: () => 'key',
              }),
              taskObject: await getRunError(
                { method: 'echo', args: [1] },
                { transferList: [] },
              ),
              emptyMethod: await getRunError(''),
            };
            compilation.emitAsset(
              'results.json',
              new sources.RawSource(JSON.stringify(results)),
            );
          },
        );
      });
    }),
  ],
});
