import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';

// Cross a batch boundary with enough shared edges to exercise the transpose.
const pages = Array.from({ length: 72 }, (_, i) => `page-${i}`);
const leaves = Array.from({ length: 64 }, (_, i) => `leaf-${i}`);
const modules: Record<string, string> = {
  'index.js': `
    export const routes = [
      ${pages.map((name) => `() => import(/* webpackChunkName: "${name}" */ "./${name}")`).join(',\n')},
      () => import(/* webpackChunkName: "page-0" */ "./last")
    ];
    it("loads pages sharing the route table and a named group", async () => {
      const pages = await Promise.all(routes.map(load => load()));
      expect(pages.every(page => page.value === routes.length)).toBe(true);
      expect((await pages[1].load()).value).toBe(routes.length);
    });
  `,
  'shared.js': `
    import { routes } from './index';
    ${leaves.map((name) => `import './${name}';`).join('\n')}
    export const value = routes.length;
  `,
  'last.js': `import './b.css'; import './a.css'; export { value } from './shared';`,
  'a.css': '.order { color: red; }',
  'b.css': '.order { color: blue; }',
};
for (const name of leaves) {
  modules[`${name}.js`] = `export const name = '${name}';`;
}
for (const name of pages) {
  modules[`${name}.js`] = `
    export { value } from './shared';
    ${name === 'page-0' ? "import './a.css'; import './b.css';" : ''}
    ${name === 'page-1' ? 'export const load = () => import(/* webpackChunkName: "page-2" */ "./page-2");' : ''}
  `;
}

export default defineConfig({
  entry: './index.js',
  mode: 'development',
  target: 'web',
  devtool: false,
  output: {
    filename: 'main.js',
    chunkFilename: '[name].js',
    cssChunkFilename: '[name].css',
  },
  module: { rules: [{ test: /\.css$/, type: 'css/auto' }] },
  optimization: {
    chunkIds: 'named',
    splitChunks: false,
    concatenateModules: false,
  },
  plugins: [
    new experiments.VirtualModulesPlugin(modules),
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('CheckGroups', (compilation) => {
          compilation.hooks.afterSeal.tap('CheckGroups', () => {
            for (const name of pages) {
              const group = compilation.namedChunkGroups.get(name)!;
              // Inheriting the route table must not introduce edges to every page.
              const parents = group
                .getParents()
                .map((parent) => parent.name)
                .sort();
              assert.deepEqual(
                parents,
                name === 'page-2' ? ['main', 'page-1'] : ['main'],
              );
              const chunk = compilation.namedChunks.get(name)!;
              const members = compilation.chunkGraph.getChunkModules(chunk);
              assert.ok(
                !members.some((m) => /[\\/]index\.js$/.test(m.identifier())),
              );
              const shared = members.find((m) =>
                /[\\/]shared\.js$/.test(m.identifier()),
              )!;
              assert.equal(group.getModulePreOrderIndex(shared), 1);
              assert.equal(
                group.getModulePostOrderIndex(shared),
                leaves.length,
              );
              if (name === 'page-0') {
                const chunks = compilation.chunkGraph.getModuleChunks(shared);
                assert.deepEqual(
                  new Set(chunks.map((c) => c.name)),
                  new Set(pages),
                );
              }
            }
            const stats = compilation
              .getStats()
              .toJson({ all: false, modules: true, cachedModules: true });
            const roots = stats.modules!.filter((m) =>
              m.name?.startsWith('./page-'),
            );
            for (const key of ['preOrderIndex', 'postOrderIndex'] as const) {
              roots.sort((a, b) => a[key]! - b[key]!);
              assert.deepEqual(
                roots.map((m) => m.name),
                pages.map((name) => `./${name}.js`),
              );
            }
            const css = compilation
              .getAsset('page-0.css')!
              .source.source()
              .toString();
            assert.match(css, /color: red;[\s\S]*color: blue;/);
          });
        });
      },
    }),
  ],
});
