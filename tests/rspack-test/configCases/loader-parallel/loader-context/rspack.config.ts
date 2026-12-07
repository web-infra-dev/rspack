import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

export default defineConfig({
  context: import.meta.dirname,
  mode: 'development',
  module: {
    rules: [
      {
        test: /resource\.js$/,
        oneOf: [
          {
            resourceQuery: /\?asset/,
            type: 'asset/resource',
            generator: {
              filename: 'imported-asset[ext]',
            },
          },
          {
            use: [
              {
                loader: './loader.mjs',
                parallel: true,
                options: {},
              },
            ],
          },
        ],
      },
    ],
  },
  plugins: [
    (compiler: Compiler) => {
      compiler.hooks.compilation.tap('ParallelLoaderLogHook', (compilation) => {
        compilation.hooks.log.tap('ParallelLoaderLogHook', (name, entry) => {
          if (name.endsWith('/child')) {
            entry.args.push('via-hook');
          }
          if (name.endsWith('/blocked')) {
            return true;
          }
        });
      });
    },
  ],
});
