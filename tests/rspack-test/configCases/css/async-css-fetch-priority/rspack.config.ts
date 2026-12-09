import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'web',
  module: {
    rules: [{ test: /\.css$/, type: 'css' }],
  },
});
