import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /main-thread\.js$/,
        use: [{ loader: './loader.mjs', options: {} }],
      },
      {
        test: /worker\.js$/,
        use: [{ loader: './loader.mjs', parallel: true, options: {} }],
      },
    ],
  },
});
