import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  target: 'node',
  node: {
    __dirname: false,
  },
  module: {
    rules: [
      {
        test: /modules[\\/]\d\.js$/,
        use: [{ loader: './loader.js', parallel: true, options: {} }],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const { Compilation, sources } = compiler.rspack;

      let results: unknown[];

      compiler.hooks.make.tapPromise('Test', async () => {
        const worker = compiler.worker(workerPath);
        results = await Promise.all(
          Array.from({ length: 64 }, (_, i) => worker.run('wait', i)),
        );
      });

      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tap(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          () => {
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
