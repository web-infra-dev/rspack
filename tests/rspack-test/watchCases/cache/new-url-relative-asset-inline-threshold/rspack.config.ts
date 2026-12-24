import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  output: {
    module: true,
    filename: '[name].mjs',
  },
  incremental: true,
  optimization: {
    concatenateModules: false,
  },
  module: {
    parser: {
      javascript: {
        url: 'new-url-relative',
      },
    },
    rules: [
      {
        test: /\.svg$/,
        type: 'asset',
        parser: {
          dataUrlCondition: {
            maxSize: 100,
          },
        },
        generator: {
          emit: false,
          filename: 'assets/[name][ext]',
        },
      },
    ],
  },
});
