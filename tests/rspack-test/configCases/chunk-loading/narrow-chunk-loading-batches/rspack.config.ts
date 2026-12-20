import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments, RuntimeModule } from '@rspack/core';

class Startup extends RuntimeModule {
  generate() {
    return 'globalThis.initLoaded = true;';
  }
}

const startup = definePlugin(({ hooks }) => {
  hooks.thisCompilation.tap('Startup', (compilation) => {
    const { additionalTreeRuntimeRequirements } = compilation.hooks;
    additionalTreeRuntimeRequirements.tap('Startup', () => {
      const init = compilation.namedChunks.get('init')!;
      compilation.addRuntimeModule(init, new Startup('startup'));
    });
  });
});

// Enter the same cycle from both sides across the 64-site batch boundary.
const modules: Record<string, string> = {
  'other.js': 'export const sum = () => 7;',
  'init.js': 'globalThis.initExecuted = true;',
  'left.js':
    'import "./init"; import { right } from "./right"; export const left = () => 1; export const sum = () => left() + right();',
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
        init: { test: /init\.js$/, name: 'init', enforce: true },
        left: { test: /left\.js$/, name: 'left', enforce: true },
        right: { test: /right\.js$/, name: 'right', enforce: true },
      },
    },
  },
  plugins: [new experiments.VirtualModulesPlugin(modules), startup],
});
