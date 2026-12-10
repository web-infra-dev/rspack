import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: [
    async ({ request, getResolve }) => {
      if (request !== 'resolver-round-trip') return;
      if (!getResolve) throw new Error('Expected an externals resolver');
      const resolve = getResolve();
      const specifier = './value.js?v=a\0#b\0\0#fragment';
      const callback = await new Promise((accept, reject) => {
        resolve(import.meta.dirname, specifier, (error, result) => {
          if (error) reject(error);
          else accept(result);
        });
      });
      const promise = await resolve(import.meta.dirname, specifier);
      return `var ${JSON.stringify({ callback, promise })}`;
    },
  ],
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
