import { defineConfig } from '@rspack/cli';
import { CopyRspackPlugin } from '@rspack/core';
import path from 'node:path';

export default defineConfig({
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
          from: 'assets/template',
          to: 'template/[path][name][ext]',
        },
      ],
    }),
  ],
});
