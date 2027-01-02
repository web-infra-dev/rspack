import { defineConfig } from '@rspack/cli';
import { CopyRspackPlugin } from '@rspack/core';
import path from 'node:path';

export default defineConfig((_env, { testPath }) => ({
  entry: './index.js',
  target: 'node',
  plugins: [
    new CopyRspackPlugin({
      patterns: [
        {
          from: 'assets',
          to: 'assets.v1/',
        },
        {
          from: 'assets/simple-template/simple.txt',
          to: () => `callback.v1${path.sep}`,
        },
        {
          from: 'assets/simple-template/simple.txt',
          to: () => 'forward.v1/',
        },
        {
          from: 'assets/simple-template/simple.txt',
          to: 'explicit.v1/',
          toType: 'file',
        },
        {
          from: 'assets/simple-template/simple.txt',
          to: 'template/[name].v1/',
        },
        {
          from: 'assets/glob/*/*.txt',
          to: 'copied',
          toType: 'dir',
        },
        {
          from: 'assets/simple-template',
          to: 'template/[name][ext]',
        },
        {
          // The same asset must not be overwritten through an absolute path alias.
          from: 'assets/glob/nested/one.txt',
          to: () =>
            `${testPath}/../${path.basename(testPath)}/template/simple.txt`,
          force: false,
        },
        {
          from: 'assets/template',
          to: 'template/[path][name][ext]',
        },
      ],
    }),
  ],
}));
