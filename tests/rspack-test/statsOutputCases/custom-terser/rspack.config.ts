import { defineConfig } from '@rspack/cli';
import MinimizerPlugin from 'minimizer-webpack-plugin';

export default defineConfig({
  mode: 'production',
  entry: './index',
  output: {
    filename: 'bundle.js',
  },
  optimization: {
    minimize: true,
    minimizer: [
      new MinimizerPlugin({
        minify: {
          implementation: MinimizerPlugin.terserMinify,
          options: {
            mangle: false,
            output: {
              beautify: true,
              comments: false,
            },
          },
        },
      }),
    ],
  },
  stats: {
    assets: true,
    chunkModules: false,
    modules: true,
    providedExports: true,
    usedExports: true,
  },
});
