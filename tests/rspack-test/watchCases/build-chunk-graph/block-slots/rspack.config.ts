import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  resolve: { alias: { './x$': './b' } },
  incremental: { buildChunkGraph: true },
  optimization: { splitChunks: false },
});
