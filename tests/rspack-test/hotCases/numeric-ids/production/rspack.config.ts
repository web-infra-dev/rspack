import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  optimization: {
    chunkIds: 'deterministic',
    minimize: false,
  },
});
