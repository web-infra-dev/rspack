import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  devtool: false,
  cache: {
    type: 'persistent',
  },
  optimization: {
    sideEffects: true,
  },
});
