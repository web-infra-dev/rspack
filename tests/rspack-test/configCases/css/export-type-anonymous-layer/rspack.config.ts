import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const exportTypes = ['text', 'css-style-sheet', 'style'] as const;

export default exportTypes.flatMap((exportType) =>
  [false, true].map((concatenateModules) =>
    defineConfig({
      target: 'web',
      mode: 'development',
      devtool: false,
      optimization: {
        concatenateModules,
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
  ),
);
