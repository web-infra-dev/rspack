import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: './index.js', dep: './dep.js' },
  externals: {
    selected: ['module ./dep.mjs', 'selected'],
    missing: ['module ./dep.mjs', 'absent'],
    'fs-promises': ['module fs', 'promises'],
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /lib\.js$/, name: 'shared', enforce: true },
      },
    },
  },
});
