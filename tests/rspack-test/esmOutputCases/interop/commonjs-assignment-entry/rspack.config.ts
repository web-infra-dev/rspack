import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./setup.cjs', './index.js'],
    mixed: './mixed.cjs',
    forwarded: './forwarded.cjs',
    iife: './iife.cjs',
    consumer: './consumer.js',
    alias: './alias.cjs',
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
