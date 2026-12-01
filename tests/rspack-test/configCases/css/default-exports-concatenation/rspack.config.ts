import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  mode: 'production',
  devtool: false,
  optimization: {
    concatenateModules: true,
    minimize: false,
    usedExports: true,
  },
  module: {
    rules: [
      {
        test: /\.module\.css$/,
        type: 'css/auto',
        parser: {
          namedExports: false,
        },
        generator: {
          exportsOnly: true,
          esModule: true,
          localIdentName: '[name]_[local]',
        },
      },
    ],
  },
});
