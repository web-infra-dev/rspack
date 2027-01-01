import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, experiments, type Compiler } from '@rspack/core';

// CommonJS keeps the routes separate. Each route absorbs its local module
// and copies enough connections to exercise the parallel path (4,096+).
const routes = Array.from({ length: 32 }, (_, i) => i);
const shared = Array.from({ length: 64 }, (_, i) => i);
const files: Record<string, string> = {
  'routes.js': `module.exports = [${routes.map((i) => `require('./route-${i}').default`)}];`,
};
for (const i of shared) {
  files[`shared-${i}.js`] = `module.exports = ${i};`;
}
for (const i of routes) {
  files[`route-${i}.js`] =
    `import sum from './local-${i}'; export default sum + ${i};`;
  files[`local-${i}.js`] = `
    ${shared.map((j) => `import v${j} from './shared-${j}';`).join('\n')}
    export default ${shared.map((j) => `v${j} + v${j}`).join(' + ')};
  `;
}

export default defineConfig({
  mode: 'production',
  entry: './index.js',
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    minimize: false,
  },
  plugins: [
    new experiments.VirtualModulesPlugin(files),
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap('CheckCopies', (compilation) => {
          const graph = compilation.moduleGraph;
          const groups = [...compilation.modules].filter(
            (m) => m instanceof ConcatenatedModule,
          );
          expect(groups.length).toBe(routes.length);
          const outgoing = new Set(
            groups.flatMap((group) => {
              const edges = graph.getOutgoingConnections(group);
              // Each shared module contributes one import and two references.
              expect(edges).toHaveLength(shared.length * 3);
              expect(edges.every((edge) => edge.originModule === group)).toBe(
                true,
              );
              return edges;
            }),
          );
          expect(outgoing.size).toBeGreaterThanOrEqual(4096);
          const targets = new Set([...outgoing].map((edge) => edge.module!));
          expect(targets.size).toBe(shared.length);
          for (const target of targets) {
            const copies = graph
              .getIncomingConnections(target)
              .filter(
                (edge) => edge.originModule instanceof ConcatenatedModule,
              );
            expect(copies).toHaveLength(routes.length * 3);
            expect(
              copies.every(
                (edge) => edge.module === target && outgoing.delete(edge),
              ),
            ).toBe(true);
          }
          expect(outgoing.size).toBe(0);
        });
      },
    },
  ],
});
