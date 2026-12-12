import { defineConfig } from '@rspack/cli';
import { HotModuleReplacementPlugin } from '@rspack/core';

export default defineConfig([
  {
    name: 'shared',
    mode: 'development',
    resolve: { alias: { source: './dep.js' } },
    plugins: [new HotModuleReplacementPlugin()],
  },
  {
    name: 'separate',
    dependencies: ['shared'],
    mode: 'development',
    resolve: { alias: { source: './dep.js?other' } },
    plugins: [new HotModuleReplacementPlugin()],
  },
]);
