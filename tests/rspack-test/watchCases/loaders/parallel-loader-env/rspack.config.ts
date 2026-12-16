import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  cache: false,
  module: {
    rules: [
      {
        test: /index\.js$/,
        use: [
          {
            loader: path.join(import.meta.dirname, 'env-loader.mjs'),
            parallel: true,
            options: {},
          },
        ],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const key = 'RSPACK_TEST_PARALLEL_LOADER_ENV';
      const previous = process.env[key];
      let step = 0;
      compiler.hooks.watchRun.tap('ParallelLoaderEnv', () => {
        process.env[key] = step++ === 0 ? 'first' : 'second';
      });
      compiler.hooks.shutdown.tap('ParallelLoaderEnv', () => {
        if (previous === undefined) delete process.env[key];
        else process.env[key] = previous;
      });
    }),
  ],
});
