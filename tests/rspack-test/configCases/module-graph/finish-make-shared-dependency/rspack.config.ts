import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

// Enough results for multiple writer batches and a partial final batch.
const entry = Array.from({ length: 137 }, (_, i) => `./index.js?${i}`);
const sharedPath = path.resolve(import.meta.dirname, 'shared.js');

export default defineConfig({
  entry,
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.finishMake.tap('CheckSharedDependency', (compilation) => {
        const graph = compilation.moduleGraph;
        const shared = [...compilation.modules].find(
          (module) => module.nameForCondition() === sharedPath,
        )!;
        const origins = new Set(
          graph.getIncomingConnections(shared).map((edge) => edge.originModule),
        );
        // The CommonJS assignment also references its own module.
        origins.delete(shared);
        expect(origins.size).toBe(entry.length);
        expect(origins.has(graph.getIssuer(shared))).toBe(true);
        const main = compilation.entries.get('main')!;
        for (const dependency of main.dependencies) {
          const parent = graph.getModule(dependency)!;
          expect(origins.has(parent)).toBe(true);
          expect(graph.getOutgoingConnections(parent)[0].module).toBe(shared);
        }
        expect(compilation.fileDependencies.has(sharedPath)).toBe(true);
      });
    }),
  ],
});
