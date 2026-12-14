import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';

// Exercise more imports than fit in a single batch. Two sets of imports
// enter a shared cycle through different modules.
const modules: Record<string, string> = {
  'other.js': 'module.exports = 7;',
  'left.js':
    'import { right } from "./right"; export function left() { return 1; } export const sum = () => left() + right();',
  'right.js':
    'import { left } from "./left"; export function right() { return 2; } export const sum = () => right() + left();',
};
const loaders = Array.from({ length: 67 }, (_, i) => {
  const dep = i % 3 === 1 ? 'left' : 'right';
  if (i === 0) {
    modules['item-0.js'] = 'export const value = require("./other");';
  } else {
    modules[`item-${i}.js`] =
      i % 3 === 0
        ? `export const value = ${i};`
        : `import { sum } from "./${dep}"; export const value = ${i} + sum();`;
  }
  return `() => import(/* webpackChunkName: "items" */ "./item-${i}")`;
});
modules['loaders.js'] = `export default [${loaders.join(',')}];`;

export default defineConfig({
  mode: 'production',
  target: 'node',
  optimization: {
    chunkIds: 'named',
    concatenateModules: false,
    minimize: false,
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
