import { defineConfig } from '@rspack/cli';

export default defineConfig({
  node: {
    __dirname: false,
    __filename: false,
  },
  mode: 'production',
  optimization: {
    moduleIds: 'deterministic',
    mangleExports: 'size',
    inlineExports: false,
  },
});
