import path from 'node:path';
import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /value\.js$/,
        oneOf: [
          {
            resourceQuery: /^\?options$/,
            use: {
              loader: path.join(import.meta.dirname, 'options-loader.cjs'),
              options: { greeting: 'hello' },
            },
          },
          {
            resourceQuery: /^\?options-and-fragment$/,
            use: {
              loader: './options-loader.cjs?original=1#fragment',
              options: 'greeting=hello',
            },
          },
          { use: './import-loader.mjs' },
        ],
      },
      {
        test: /\.virtual$/,
        use: {
          loader: './options-loader.cjs',
          options: { greeting: 'matched virtual resource' },
        },
      },
    ],
  },
});
