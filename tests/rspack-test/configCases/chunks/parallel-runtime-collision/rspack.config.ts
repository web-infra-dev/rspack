import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';

// Keep both async roots large enough for the parallel scheduler. Comparing
// the joined runtime key or just the number of runtimes breaks these cases.
const helpers = Array.from({ length: 40 }, (_, i) => `helper-${i}`);
const imports = helpers.map((name) => `import './${name}';`).join('\n');
const shared = `import(/* webpackChunkName: "shared" */ "./shared")`;
const second = `import(/* webpackChunkName: "second" */ "./second")`;

export default [false, true].map((equalSize, index) => {
  // {a,b} vs {a_b}, then {a,b_c} vs {a_b,c}.
  const entry: Record<string, string> = { a: './a', a_b: './a_b' };
  if (equalSize) {
    entry.b_c = './b';
    entry.c = './c';
  } else {
    entry.b = './b';
  }
  const modules: Record<string, string> = {
    'a.js': `globalThis.loadA = () => ${shared};`,
    'b.js': `globalThis.loadB = () => ${shared};`,
    'c.js': `globalThis.loadC = () => ${second};`,
    'a_b.js': `
      it('keeps dependencies of the second runtime group (${index})', async () => {
        const m = await ${second};
        expect(m.value()).toBe(22);
      });
    `,
    'shared.js': `${imports} export const x = 1;`,
    'second.js': `${imports} import { bar } from './leaf'; export const value = () => bar();`,
    'leaf.js': 'export const bar = () => 22;',
  };
  for (const name of helpers) {
    modules[`${name}.js`] = `globalThis['${name}'] = true;`;
  }
  return defineConfig({
    mode: 'production',
    target: 'node',
    entry,
    output: {
      filename: `[name]-${index}.js`,
      chunkFilename: `[name]-${index}.js`,
    },
    plugins: [new experiments.VirtualModulesPlugin(modules)],
  });
});
