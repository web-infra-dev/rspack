import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node18',
  cache: { type: 'persistent' },
  entry: { first: './first.js', second: './second.js' },
  output: {
    filename: '[name].mjs',
    chunkFilename: '[name].mjs',
    module: true,
    library: { type: 'modern-module' },
  },
  optimization: { mangleExports: 'size', minimize: false },
});
