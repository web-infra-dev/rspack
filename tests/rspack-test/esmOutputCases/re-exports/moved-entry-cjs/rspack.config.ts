import { defineConfig } from '@rspack/cli';

const shared = /(?:index\.js|consumer\.js|other\.cjs)$/;

export default defineConfig({
  entry: {
    // Keep the two forwarders in separate facades.
    reversed: ['./alias.js?reversed', './index.js'],
    main: ['./index.js', './alias.js'],
    guarded: ['./guarded.js', './index.js'],
    local: ['./local.js', './consumer.js'],
    other: './other.cjs',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        dep: { test: /lib\.cjs$/, name: 'dep', enforce: true },
        shared: { test: shared, name: 'shared', enforce: true },
      },
    },
  },
});
