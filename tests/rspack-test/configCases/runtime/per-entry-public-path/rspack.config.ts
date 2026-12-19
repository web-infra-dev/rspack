import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    first: { import: './first.js', publicPath: '/first/' },
    second: { import: './second.js', publicPath: '/second/' },
  },
  output: {
    filename: '[name].js',
  },
});
