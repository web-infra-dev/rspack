import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    mangleExports: false,
    minimize: true,
  },
});
