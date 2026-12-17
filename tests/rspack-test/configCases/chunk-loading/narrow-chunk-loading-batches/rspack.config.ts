import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';

// Enter the same cycle from both sides across the 64-site batch boundary.
const modules: Record<string, string> = {
  'other.js': 'export const sum = () => 7;',
  'left.js':
    'import { right } from "./right"; export const left = () => 1; export const sum = () => left() + right();',
  'right.js':
    'import { left } from "./left"; export const right = () => 2; export const sum = () => right() + left();',
};
const loaders = Array.from({ length: 67 }, (_, i) => {
  const dep = i === 0 ? 'other' : ['', 'left', 'right'][i % 3];
  modules[`item-${i}.js`] = dep
    ? `import { sum } from "./${dep}"; export const value = ${i} + sum();`
    : `export const value = ${i};`;
  return `() => import(/* webpackChunkName: "items" */ "./item-${i}")`;
});
modules['loaders.js'] = `export default [${loaders.join(',')}];`;

export default defineConfig({
  target: 'node',
  optimization: {
    chunkIds: 'named',
    concatenateModules: false,
    splitChunks: {
      cacheGroups: {
        other: { test: /other\.js$/, name: 'other', enforce: true },
        left: { test: /left\.js$/, name: 'left', enforce: true },
        right: { test: /right\.js$/, name: 'right', enforce: true },
      },
    },
  },
  plugins: [new experiments.VirtualModulesPlugin(modules)],
});
