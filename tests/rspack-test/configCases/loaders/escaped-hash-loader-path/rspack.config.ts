import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    escapedHash: './index.js?escaped-hash',
    fragment: './index.js?fragment',
  },
  module: {
    rules: [
      { resourceQuery: /^\?escaped-hash$/, use: './loader.cjs\0#missing' },
      { resourceQuery: /^\?fragment$/, use: './loader.cjs#fragment' },
    ],
  },
});
