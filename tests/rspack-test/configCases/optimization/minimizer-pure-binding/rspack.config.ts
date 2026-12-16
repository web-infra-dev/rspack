import { defineConfig } from '@rspack/cli';
import { SwcJsMinimizerRspackPlugin } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  devtool: 'source-map',
  optimization: {
    minimize: true,
    minimizer: [
      new SwcJsMinimizerRspackPlugin({
        minimizerOptions: {
          compress: { pure_funcs: ['discard'] },
          format: { asciiOnly: true },
        },
      }),
    ],
  },
});
