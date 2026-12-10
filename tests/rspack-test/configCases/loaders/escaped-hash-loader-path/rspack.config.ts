import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    escapedHash: './index.js?escaped-hash',
    fragment: './index.js?fragment',
    unescapedHashWithQuery: './index.js?unescaped-hash-with-query',
  },
  module: {
    rules: [
      {
        resourceQuery: /^\?escaped-hash$/,
        use: './project\0#hash/loader.cjs\0#missing',
      },
      {
        resourceQuery: /^\?fragment$/,
        use: './project\0#hash/loader.cjs#fragment',
      },
      {
        resourceQuery: /^\?unescaped-hash-with-query$/,
        use: './project#hash/loader.cjs?flag',
      },
    ],
  },
});
