import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./setup.cjs', './setup.mjs', './index.js'],
    mixed: './mixed.cjs',
    forwarded: './forwarded.cjs',
    iife: './iife.cjs',
    consumer: './consumer.js',
    alias: ['./alias-setup.cjs', './alias.cjs'],
    reads: './reads.js',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /alias\.cjs$/, name: 'shared', enforce: true },
      },
    },
  },
});
