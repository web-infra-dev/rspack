import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./setup.cjs', './index.js'],
    mixed: './mixed.cjs',
    forwarded: './forwarded.cjs',
    iife: './iife.cjs',
    alias: './alias.cjs',
    reads: './reads.js',
  },
});
