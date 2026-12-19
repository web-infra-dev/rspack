import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    mixed: './mixed.cjs',
    forwarded: './forwarded.cjs',
    reads: './reads.js',
  },
});
