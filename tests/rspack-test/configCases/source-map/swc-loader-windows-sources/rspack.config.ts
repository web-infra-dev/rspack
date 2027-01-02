import { defineConfig } from '@rspack/cli';

export default defineConfig({
  devtool: 'source-map',
  module: {
    rules: [
      {
        test: /vendor\.js$/,
        use: ['./sources-loader.mjs', 'builtin:swc-loader'],
      },
    ],
  },
});
