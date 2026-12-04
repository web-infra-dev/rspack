import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      { test: /value\u200b?\.js$/, use: './import-loader.mjs' },
      {
        test: /value\.js$/,
        resourceQuery: /^\?with-loader$/,
        use: {
          loader: './inline-loader.mjs',
          ident: 'inline#loader',
          options: { marker: 'inline loader ran' },
        },
      },
    ],
  },
});
