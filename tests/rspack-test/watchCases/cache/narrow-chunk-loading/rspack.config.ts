import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  cache: true,
  incremental: false,
  experiments: { newCache: true },
  optimization: {
    chunkIds: 'named',
    splitChunks: {
      cacheGroups: {
        heavy: { test: /heavy\.js$/, name: 'heavy', enforce: true },
      },
    },
  },
});
