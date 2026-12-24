import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].map((concatenateModules) =>
    defineConfig({
      externals: {
        fs: 'node-commonjs fs',
        path: 'node-commonjs path',
      },
      target: 'web',
      mode: 'development',
      devtool: false,
      optimization: {
        concatenateModules,
        minimize: false,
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
              localIdentName: '[local]',
            },
          },
        ],
      },
    }),
  ),
);
