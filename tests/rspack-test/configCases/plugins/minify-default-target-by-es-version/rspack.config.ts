import { defineConfig } from '@rspack/cli';
import { rspack, type RspackOptions } from '@rspack/core';

function createConfig(esTarget: 'es2022' | 'es2015'): RspackOptions {
  return {
    name: esTarget,
    externals: {
      fs: 'node-commonjs fs',
      path: 'node-commonjs path',
    },
    target: ['web', esTarget],
    output: {
      filename: `${esTarget}-[name].js`,
      cssFilename: `${esTarget}-[name].css`,
    },
    node: {
      __dirname: false,
      __filename: false,
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    plugins: [
      new rspack.DefinePlugin({
        __TARGET__: JSON.stringify(esTarget),
      }),
    ],
    optimization: {
      minimize: true,
    },
  };
}

export default defineConfig([createConfig('es2022'), createConfig('es2015')]);
