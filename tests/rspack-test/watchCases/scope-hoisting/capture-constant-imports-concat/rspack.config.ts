import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  optimization: {
    concatenateModules: true,
    minimize: false,
    inlineExports: false,
  },
});
