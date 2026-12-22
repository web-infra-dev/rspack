import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { type RspackOptions, rspack } from '@rspack/core';

const filename = '[name]-[contenthash:16].js';

const outputs = {
  named: { filename, sourceMapFilename: `${filename}.map` },
  standalone: {
    filename: '[contenthash:16].js',
    sourceMapFilename: '[contenthash].map',
  },
};

function config(
  variant: keyof typeof outputs,
  version: number,
  realContentHash = true,
): RspackOptions {
  return {
    mode: 'production',
    target: 'web',
    devtool: 'source-map',
    entry: {
      shared: { import: './shared.js', runtime: 'runtime' },
      copy: { import: './shared.js', runtime: 'runtime' },
      app: { import: './app.js', dependOn: 'shared' },
    },
    output: {
      ...outputs[variant],
      path: path.join(
        import.meta.dirname,
        'dist',
        `${variant}-${version}-${realContentHash}`,
      ),
      module: true,
      chunkFormat: 'module',
      chunkLoading: 'import',
      chunkFilename: filename,
    },
    optimization: {
      moduleIds: 'deterministic',
      chunkIds: 'deterministic',
      realContentHash,
      mergeDuplicateChunks: false,
      minimize: false,
    },
    plugins: [new rspack.DefinePlugin({ APP_VERSION: version })],
  };
}

export default defineConfig([
  config('named', 1),
  config('named', 2),
  config('standalone', 1),
  config('standalone', 2),
  config('standalone', 1, false),
  config('standalone', 2, false),
]);
