import { defineConfig } from '@rspack/cli';
import { type Configuration, CssExtractRspackPlugin } from '@rspack/core';

function config(
  index: number,
  concatenate: boolean,
  extract: boolean,
): Configuration {
  return {
    mode: 'production',
    target: 'web',
    output: {
      filename: `bundle${index}.js`,
      chunkFilename: `${index}-[name].js`,
      cssChunkFilename: `${index}-[name].css`,
    },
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
      concatenateModules: concatenate,
      minimize: false,
      splitChunks: {
        cacheGroups: {
          shared: {
            test: /(?:shared\.js|icon\.txt)$/,
            name: 'shared',
            enforce: true,
          },
          heavy: { test: /heavy\.js$/, name: 'heavy', enforce: true },
          style: { test: /style\.css$/, name: 'style', enforce: true },
          mixed: { test: /mixed\.(js|css)$/, name: 'mixed', enforce: true },
          weak: { test: /weak-dep\.js$/, name: 'weak-dep', enforce: true },
          direct: { test: /direct\.js$/, name: 'direct', enforce: true },
        },
      },
    },
    plugins: extract
      ? [new CssExtractRspackPlugin({ chunkFilename: `${index}-[name].css` })]
      : [],
  };
}

export default defineConfig([config(0, true, false), config(1, false, true)]);
