import { defineConfig } from '@rspack/cli';
import { rspack as webpack } from '@rspack/core';
import MinimizerPlugin from 'minimizer-webpack-plugin';

export default defineConfig({
  node: {
    __dirname: false,
    __filename: false,
  },
  entry: {
    bundle0: ['./index.js'],
    'some-test': ['./test.js'],
  },
  output: {
    filename: '[name].js',
  },
  optimization: {
    minimizer: [new MinimizerPlugin()],
  },
  plugins: [
    new webpack.SourceMapDevToolPlugin({
      filename: 'sourcemaps/[file].map',
      append: '\n//# sourceMappingURL=http://localhost:50505/[file].map',
    }),
  ],
});
