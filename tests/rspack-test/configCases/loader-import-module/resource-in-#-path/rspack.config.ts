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
          ident: 'inline\0options#loader',
          options: { marker: 'inline loader ran' },
        },
      },
      {
        test: /matched\.js$/,
        resourceQuery: /^\?trailing-nul=a\x00$/,
        resourceFragment: /^#fragment$/,
        use: {
          loader: './inline-loader.mjs',
          options: { marker: 'matched the resource fragment' },
        },
      },
    ],
  },
});
