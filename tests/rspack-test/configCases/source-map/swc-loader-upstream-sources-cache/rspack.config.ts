import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { DefinePlugin, type RspackOptions } from '@rspack/core';

const root = import.meta.dirname;

const createConfig = (
  name: string,
  context: string,
  loaders = ['loader.mjs'],
): RspackOptions => ({
  name,
  context,
  mode: 'development',
  devtool: 'source-map',
  cache: true,
  entry: path.join(root, 'app/index.js'),
  node: {
    __filename: false,
  },
  output: {
    devtoolModuleFilenameTemplate: '[resource]',
  },
  module: {
    rules: [
      {
        test: /card\.js$/,
        use: [
          { loader: 'builtin:swc-loader', cache: true },
          ...loaders.map((loader) => path.join(root, loader)),
        ],
      },
    ],
  },
  plugins: [new DefinePlugin({ COMPILER_NAME: JSON.stringify(name) })],
});

export default defineConfig([
  createConfig('root', root),
  // The source names the module only relative to this context.
  {
    ...createConfig('app', path.join(root, 'app')),
    dependencies: ['root'],
  },
  // With a second loader, the source keeps the query.
  {
    ...createConfig('two-loaders', path.join(root, 'app'), [
      'pass.mjs',
      'loader.mjs',
    ]),
    dependencies: ['app'],
  },
]);
