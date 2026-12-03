import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  entry: './index.jsx',
  output: {
    filename: 'bundle0.jsx',
  },
  module: {
    rules: [
      {
        test: /\.jsx$/,
        parser: {
          jsx: true,
        },
      },
    ],
  },
  optimization: {
    concatenateModules: false,
    minimize: false,
    mangleExports: false,
  },
});
