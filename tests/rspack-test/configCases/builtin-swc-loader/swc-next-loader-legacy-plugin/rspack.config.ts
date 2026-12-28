import { defineConfig } from '@rspack/cli';

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /\.js$/,
        loader: 'builtin:swc-next-loader',
        options: {
          jsc: {
            experimental: {
              plugins: [['@swc/plugin-remove-console', {}]],
            },
          },
        },
      },
    ],
  },
});
