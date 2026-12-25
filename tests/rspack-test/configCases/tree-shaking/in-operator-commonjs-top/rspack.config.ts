import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry: './index.mjs',
  optimization: {
    mangleExports: 'size',
    minimize: true,
  },
});
