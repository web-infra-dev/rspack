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
            const incoming =
              compilation.moduleGraph.getIncomingConnections(shared);
            expect(
              incoming.map((edge) => filename(edge.originModule)).sort(),
            ).toEqual(['cycle.js', 'index.js', 'other.js']);
          });
        });
      },
    },
  ],
});
