import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig([
  {
    entry: './target.js',
    target: ['web', 'es2022'],
    output: {
      filename: 'default-es2022.js',
    },
    optimization: {
      minimize: true,
    },
  },
  {
    entry: './target.js',
    target: ['web', 'es2022'],
    output: {
      filename: 'compress-true-es2022.js',
    },
    optimization: {
      minimize: true,
      minimizer: [
        new rspack.SwcJsMinimizerRspackPlugin({
          minimizerOptions: {
            compress: true,
          },
        }),
      ],
    },
  },
  {
    entry: './target.js',
    target: ['web', 'es2022'],
    output: {
      filename: 'custom-compress-es2022.js',
    },
    optimization: {
      minimize: true,
      minimizer: [
        new rspack.SwcJsMinimizerRspackPlugin({
          minimizerOptions: {
            compress: {
              drop_console: true,
              unsafe_arrows: true,
            },
          },
        }),
      ],
    },
  },
  {
    entry: './target.js',
    target: ['web', 'es5'],
    output: {
      filename: 'override-minimizer-ecma-2022.js',
    },
    optimization: {
      minimize: true,
      minimizer: [
        new rspack.SwcJsMinimizerRspackPlugin({
          minimizerOptions: {
            ecma: 2022,
          },
        }),
      ],
    },
  },
  {
    entry: './target.js',
    target: ['web', 'es2022'],
    output: {
      filename: 'override-compress-es5.js',
    },
    optimization: {
      minimize: true,
      minimizer: [
        new rspack.SwcJsMinimizerRspackPlugin({
          minimizerOptions: {
            ecma: 2022,
            compress: {
              ecma: 5,
              unsafe_arrows: true,
            },
          },
        }),
      ],
    },
  },
  {
    entry: './target.js',
    target: ['web', 'es5'],
    output: {
      filename: 'target-es5.js',
    },
    optimization: {
      minimize: true,
    },
  },
  {
    entry: './index.js',
    target: 'node',
    output: {
      filename: 'runner.js',
    },
    externalsPresets: {
      node: true,
    },
    node: {
      __dirname: false,
    },
  },
]);
