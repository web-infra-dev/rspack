import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const configs = [];

for (const exportType of [
  'link',
  'style',
  'text',
  'css-style-sheet',
] as const) {
  for (const first of ['a', 'c'] as const) {
    const i = configs.length;
    const uniqueName = `${exportType}-${first}-first`;
    configs.push(
      defineConfig({
        target: 'web',
        mode: 'development',
        devtool: false,
        entry:
          exportType === 'link'
            ? first === 'a'
              ? {
                  main: './link.js',
                  a: './a.css',
                  c: './c.css',
                  sa: './sa.css',
                  sc: './sc.css',
                }
              : {
                  main: './link.js',
                  c: './c.css',
                  a: './a.css',
                  sc: './sc.css',
                  sa: './sa.css',
                }
            : { main: `./${first}-first.js` },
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
              parser: { exportType },
            },
          ],
        },
        plugins: [
          new rspack.DefinePlugin({
            CASE: {
              exportType: JSON.stringify(exportType),
              first: JSON.stringify(first),
              uniqueName: JSON.stringify(uniqueName),
            },
          }),
        ],
        node: { __dirname: false },
      }),
    );
  }
}

// Style export with concatenateModules: true (production mode)
{
  const i = configs.length;
  const uniqueName = 'style-concatenated';
  configs.push(
    defineConfig({
      target: 'web',
      mode: 'production',
      devtool: false,
      entry: { main: './a-only-concat.js' },
      output: {
        uniqueName,
        filename: `bundle${i}-[name].js`,
      },
      optimization: {
        concatenateModules: true,
        minimize: false,
      },
      module: {
        rules: [
          {
            test: /\.css$/,
            type: 'css',
            parser: { exportType: 'style' },
          },
        ],
      },
      plugins: [
        new rspack.DefinePlugin({
          CASE: {
            exportType: JSON.stringify('style'),
            first: JSON.stringify('a'),
            uniqueName: JSON.stringify(uniqueName),
          },
        }),
      ],
    }),
  );
}

export default configs;
