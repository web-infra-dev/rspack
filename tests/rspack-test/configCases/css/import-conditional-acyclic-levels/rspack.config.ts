import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default (['link', 'style', 'text', 'css-style-sheet'] as const).map(
  (exportType, i) =>
    defineConfig({
      target: 'web',
      mode: 'development',
      devtool: false,
      entry:
        exportType === 'link'
          ? { main: './link.js', root: './root.css' }
          : { main: './index.js' },
      output: {
        uniqueName: exportType,
        filename: `bundle${i}-[name].js`,
        cssFilename: `bundle${i}-[name].css`,
      },
      module: {
        rules: [
          {
            test: /\.css$/,
            type: 'css',
            parser: { exportType },
          },
        ],
      },
      plugins: [
        new rspack.DefinePlugin({
          CASE: { exportType: JSON.stringify(exportType) },
        }),
      ],
      node: { __dirname: false },
    }),
);
