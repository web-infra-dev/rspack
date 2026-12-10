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
          { use: './import-loader.mjs' },
        ],
      },
    ],
  },
});
