import { defineConfig } from '@rspack/cli';

const heavy = { test: /heavy\.js$/, name: 'heavy', enforce: true };
export default defineConfig({
  mode: 'production',
  cache: true,
  incremental: false,
  optimization: { chunkIds: 'named', splitChunks: { cacheGroups: { heavy } } },
});
