import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: './index.js',
  resolve: {
    extensions: ['.js', '.extra/entry.js'],
  },
});
