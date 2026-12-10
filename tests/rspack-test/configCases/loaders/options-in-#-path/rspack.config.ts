import path from 'node:path';
import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /value\.js$/,
        resourceQuery: /^\?(?:query|escaped=hello)$/,
        use: {
          loader: path.join(import.meta.dirname, 'loader.mjs'),
          ident: 'greeting\0options',
          options: { greeting: 'hello' },
        },
      },
      {
        test: /value\.js$/,
        resourceQuery: /^\?loader-query$/,
        use: `${path.join(import.meta.dirname, 'loader.mjs').replaceAll('#', '\0#')}?greeting=from-request`,
      },
    ],
  },
});
