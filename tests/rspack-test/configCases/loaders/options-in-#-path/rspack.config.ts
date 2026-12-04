import path from 'node:path';
import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /value\.js$/,
        use: {
          loader: path.join(import.meta.dirname, 'loader.mjs'),
          options: { greeting: 'hello' },
        },
      },
    ],
  },
});
