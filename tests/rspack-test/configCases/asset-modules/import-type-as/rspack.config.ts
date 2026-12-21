import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      { test: /plain\.js$/, loader: './mark-loader.mjs' },
      { test: /\.css$/, type: 'asset/resource' },
      {
        with: { type: 'text' },
        resourceQuery: '?transform',
        loader: './mark-loader.mjs',
      },
    ],
  },
});
