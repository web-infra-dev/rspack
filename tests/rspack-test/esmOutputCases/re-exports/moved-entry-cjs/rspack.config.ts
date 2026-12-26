import { defineConfig } from '@rspack/cli';

const shared = /(?:index\.js|consumer\.js|relay\.js|shadow\.js|other\.cjs)$/;
const cacheGroups = {
  helper: { test: /barrel\.js$/, name: 'helper', enforce: true },
  dep: { test: /(?:lib|star)\.cjs$|then\.js$/, name: 'dep', enforce: true },
  target: { test: /target\.js$/, name: 'target', enforce: true },
  shared: { test: shared, name: 'shared', enforce: true },
};

export default defineConfig({
  entry: {
    // Keep the two forwarders in separate facades.
    reversed: ['./alias.js?reversed', './index.js'],
    main: ['./index.js', './alias.js', './alias'],
    moved: ['./barrel.js', './index.js'],
    guarded: ['./guarded.js', './index.js', './target.js'],
    shadow: './shadow.js',
    callable: './then.js',
    local: ['./local.js', './consumer.js', './relay.js'],
    other: './other.cjs',
  },
  optimization: { splitChunks: { cacheGroups } },
});
