import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { type Compiler, type Module, NormalModule } from '@rspack/core';

const name = 'WorkerDependencies';

export default defineConfig({
  mode: 'development',
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.compilation.tap(name, (compilation) => {
          const seen = new Set<string>();
          compilation.hooks.buildModule.tap(name, (module) => {
            const id = module.identifier();
            expect(seen.has(id)).toBe(false);
            seen.add(id);
          });
          compilation.hooks.finishModules.tap(name, () => {
            const filename = (module: Module | null) =>
              module instanceof NormalModule && path.basename(module.resource);
            const shared = Array.from(compilation.modules).find(
              (module) => filename(module) === 'shared.js',
            )!;
            const graph = compilation.moduleGraph;
            const parents = (module: Module) =>
              graph
                .getIncomingConnections(module)
                .map((edge) => filename(edge.originModule));
            expect(parents(shared).sort()).toEqual([
              'cycle.js',
              'index.js',
              'other.js',
            ]);

            // Any parent may win, but the issuer chain must reach the entry.
            const visited = new Set<string>();
            let current = shared;
            for (;;) {
              const issuer = graph.getIssuer(current);
              if (!issuer) break;
              const id = current.identifier();
              expect(visited.has(id)).toBe(false);
              visited.add(id);
              expect(parents(current)).toContain(filename(issuer));
              current = issuer;
            }
            expect(filename(current)).toBe('index.js');
          });
        });
      },
    },
  ],
});
