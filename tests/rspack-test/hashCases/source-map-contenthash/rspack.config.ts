import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const filename = '[name]-[contenthash:16].js';

function config(version: number, standalone: boolean) {
  return defineConfig({
    mode: 'production',
    target: 'web',
    devtool: 'source-map',
    entry: {
      shared: { import: './shared.js', runtime: 'runtime' },
      app: { import: './app.js', dependOn: 'shared' },
    },
    output: {
      path: path.join(
        import.meta.dirname,
        'dist',
        `${standalone ? 'standalone' : 'named'}-${version}`,
      ),
      module: true,
      chunkFormat: 'module',
      chunkLoading: 'import',
      filename,
      chunkFilename: filename,
      sourceMapFilename: standalone ? '[contenthash].map' : `${filename}.map`,
      hashFunction: 'sha256',
    },
    optimization: {
      moduleIds: 'deterministic',
      chunkIds: 'deterministic',
      realContentHash: true,
      minimize: false,
    },
    plugins: [new rspack.DefinePlugin({ APP_VERSION: version })],
  });
}

export default defineConfig([
  config(1, false),
  config(2, false),
  config(1, true),
  config(2, true),
]);
