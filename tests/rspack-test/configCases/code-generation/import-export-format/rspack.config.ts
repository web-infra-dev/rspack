import { defineConfig } from '@rspack/cli';

export default defineConfig({
  node: {
    __dirname: false,
    __filename: false,
  },
  optimization: {
    moduleIds: 'deterministic',
    concatenateModules: true,
    usedExports: true,
    providedExports: true,
    minimize: false,
    mangleExports: 'size',
    inlineExports: false,
  },
});
