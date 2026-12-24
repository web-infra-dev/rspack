import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const exportTypes = ['link', 'style', 'text', 'css-style-sheet'] as const;

export default exportTypes.map((exportType, i) => {
  const uniqueName = `cycle-${exportType}`;
  return defineConfig({
    target: 'web',
    mode: 'development',
    devtool: false,
    entry:
      exportType === 'link'
        ? { main: './link.js', style: './style.css', loaded: './loaded.css' }
        : { main: './index.js' },
    output: {
      uniqueName,
      filename: `bundle${i}-[name].js`,
      cssFilename: `bundle${i}-[name].css`,
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css',
          parser: {
            exportType,
          },
        },
      ],
    },
    plugins: [
      new rspack.DefinePlugin({
        EXPORT_TYPE: JSON.stringify(exportType),
        UNIQUE_NAME: JSON.stringify(uniqueName),
      }),
    ],
    node: { __dirname: false },
  });
});
