import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  node: {
    __dirname: false,
    __filename: false,
  },
  optimization: {
    usedExports: false,
    concatenateModules: false,
    minimize: false,
    mangleExports: false,
    inlineExports: false,
  },
});
