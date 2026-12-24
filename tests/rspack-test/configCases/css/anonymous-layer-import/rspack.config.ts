import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const exportTypes = ['link', 'style', 'text', 'css-style-sheet'] as const;

export default exportTypes.map((exportType) =>
  defineConfig({
    target: 'web',
    mode: 'development',
    devtool: false,
    externals: {
      fs: 'node-commonjs fs',
      path: 'node-commonjs path',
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
          parser: {
            exportType,
          },
        },
      ],
    },
    plugins: [
      new rspack.DefinePlugin({
        EXPORT_TYPE: JSON.stringify(exportType),
      }),
    ],
  }),
);
