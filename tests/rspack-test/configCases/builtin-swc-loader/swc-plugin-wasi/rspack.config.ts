import { defineConfig } from '@rspack/cli';

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /\.js$/,
        loader: 'builtin:swc-loader',
        options: {
          jsc: {
            experimental: {
              plugins: [[`${import.meta.dirname}/plugin.wasm`, {}]],
            },
          },
        },
      },
    ],
  },
});
