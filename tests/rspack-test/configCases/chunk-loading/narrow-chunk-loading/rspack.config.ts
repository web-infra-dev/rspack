import { defineConfig } from '@rspack/cli';
import { type Configuration, CssExtractRspackPlugin } from '@rspack/core';

const split = (name: string, test: RegExp) => ({ name, test, enforce: true });

function config(extract: boolean): Configuration {
  return {
    target: 'web',
    module: {
      rules: [
        { test: /\.txt$/, type: 'asset/resource' },
        extract
          ? {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [CssExtractRspackPlugin.loader, 'css-loader'],
            }
          : { test: /\.css$/, type: 'css' },
      ],
    },
    optimization: {
      chunkIds: 'named',
      concatenateModules: !extract,
      splitChunks: {
        cacheGroups: {
          shared: split('shared', /shared\.js$|icon\.txt$/),
          heavy: split('heavy', /heavy\.js$/),
          style: split('style', /style\.css$/),
          mixed: split('mixed', /plugin\.js$|mixed\.css$/),
          weak: split('weak-dep', /weak-dep\.js$/),
          direct: split('direct', /direct\.js$/),
        },
      },
    },
    plugins: extract ? [new CssExtractRspackPlugin()] : [],
  };
}

export default defineConfig([config(false), config(true)]);
