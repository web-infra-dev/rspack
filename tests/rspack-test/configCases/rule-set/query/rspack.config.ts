import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        resourceFragment: '#logical',
        mimetype: { not: [/^$/] },
        resourceQuery: { or: [[/^$/]] },
        use: './loader.mjs?logical',
      },
      {
        resourceQuery: /^$/,
        resourceFragment: /^#empty/,
        use: './loader.mjs?empty',
      },
      {
        resourceQuery: /^\?loader/,
        use: './loader.mjs?query',
      },
      {
        resourceQuery: /[\\/]src[\\/]/,
        use: './loader.mjs?segment',
      },
    ],
  },
});
