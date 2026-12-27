import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

export default defineConfig({
  optimization: {
    splitChunks: {
      minSize: 1,
    },
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap('CheckNestedBlocks', (compilation) => {
        compilation.hooks.finishModules.tap('CheckNestedBlocks', (modules) => {
          const entry = [...modules].find(
            (module) =>
              module instanceof NormalModule &&
              module.rawRequest === './index.js',
          );
          const blocks = entry!.blocks;
          expect(blocks).toHaveLength(1);
          const [outer] = blocks;
          const requests = [outer, ...outer.blocks].map((block) => {
            const deps = block.dependencies;
            for (const [index, dep] of deps.entries()) {
              expect(compilation.moduleGraph.getParentBlockIndex(dep)).toBe(
                index,
              );
            }
            return deps.map((dep) => dep.request);
          });
          // require.ensure itself has no request.
          expect(requests).toEqual([
            [undefined, './a', './a', './a'],
            [undefined, './b', './c', './b', './c'],
            [undefined, './b', './d', './b', './d'],
            [undefined, './b', './b'],
          ]);
        });
      });
    }),
  ],
});
