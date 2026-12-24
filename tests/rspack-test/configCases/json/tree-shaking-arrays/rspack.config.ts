import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  devtool: false,
  optimization: { minimize: false },
});
