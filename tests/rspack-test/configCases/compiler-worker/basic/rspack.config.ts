import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { defineConfig, definePlugin } from '@rspack/cli';

const resolve = (file: string) => path.join(import.meta.dirname, file);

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
            const run = async (file: string) => {
              const worker = compiler.worker(resolve(file));
              const [isMainThread, sum, product] = await Promise.all([
                worker.run('isMainThread'),
                worker.run('add', 1, 2),
                worker.run('multiply', 2, 3),
              ]);
              return { isMainThread, sum, product };
            };

            const file = resolve('worker.js');
            const worker = compiler.worker(file);
            const map = new Map([['key', new Set([1])]]);
            const date = new Date(0);
            const bytes = new Uint8Array([1, 2, 3]);

            const results = {
              cjs: await run('worker.js'),
              esm: await run('worker.mjs'),
              asyncEsm: await run('async-worker.mjs'),
              clone: {
                map: (await worker.run('echo', map)).get('key').has(1),
                date: (await worker.run('echo', date)).getTime() === 0,
                undefinedArgument: await worker.run('isUndefined', undefined),
                bytes: await worker.run('fill', bytes),
                inputBytes: [...bytes],
              },
              shared: {
                samePath: compiler.worker(file) === worker,
                fileUrl: compiler.worker(pathToFileURL(file)) === worker,
                numWorkers: compiler.worker(file, { numWorkers: 2 }) === worker,
                inline: compiler.worker(file, { numWorkers: 0 }) === worker,
              },
              concurrent: await Promise.all(
                Array.from({ length: 32 }, (_, i) => worker.run('echo', i)),
              ),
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
