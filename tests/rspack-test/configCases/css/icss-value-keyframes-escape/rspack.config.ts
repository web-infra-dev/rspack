import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['development', 'production'] as const).map((mode, idx) =>
    defineConfig({
      name: mode,
      mode,
      devtool: false,
      entry: './index.js',
      target: 'web',
      externals: {
        fs: 'node-commonjs fs',
        path: 'node-commonjs path',
      },
      output: {
        filename: `bundle${idx}.js`,
        cssFilename: `bundle${idx}.css`,
      },
      node: {
        __dirname: false,
        __filename: false,
      },
      module: {
        rules: [
          {
            test: /\.css$/,
            type: 'css/module',
            generator: {
              localIdentName: '[base]__[local]',
            },
          },
        ],
      },
      optimization: {
        minimize: false,
      },
      experiments: {
        css: true,
      },
    }),
  ),
);
