import { defineConfig } from '@rspack/cli';
import { CopyRspackPlugin } from '@rspack/core';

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
