import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack, type Compilation, type Compiler } from '@rspack/core';

const observations: [number, boolean][] = [];
let hostCalls = 0;
function observe(compilation: Compilation) {
  const graph = compilation.chunkGraph;
  const modules = [...compilation.chunks].flatMap((chunk) =>
    graph.getChunkModules(chunk).map((m) => m.nameForCondition()),
  );
  observations.push([
    modules.filter((file) => file?.endsWith('shared.js')).length,
    modules.includes(path.join(compilation.compiler.context, 'init.js')),
  ]);
}

export default defineConfig({
  mode: 'production',
  entry: './index.js',
  incremental: false,
  optimization: {
    splitChunks: {
      chunks: 'all',
      minSize: 30000,
      cacheGroups: {
        shared: { test: /shared\.js$/, minChunks: 2 },
      },
    },
  },
  plugins: [
    new rspack.experiments.RsdoctorPlugin({
      moduleGraphFeatures: false,
      chunkGraphFeatures: false,
      async onOptimizationTrial(compilation, timings) {
        observe(compilation);
        const init = path.join(compilation.compiler.context, 'init.js');
        switch (observations.length) {
          case 1:
            return { pure: [], minSize: 1 };
          case 2:
            expect(timings.treeShaking).toBe(0);
            expect(timings.buildChunkGraph).toBe(0);
            return { pure: [init], minSize: 1 };
          case 3:
            return { pure: [init], minSize: 30000 };
          case 4:
            expect(timings.buildChunkGraph).toBe(0);
            return { pure: [], minSize: 1 };
          case 5:
            return { pure: [init], minSize: 1 };
          default:
            return undefined;
        }
      },
    }),
    (compiler: Compiler) => {
      const name = 'ReplayTest';
      compiler.hooks.thisCompilation.tap(name, (compilation) => {
        observations.length = 0;
        hostCalls = 0;
        compilation.hooks.optimizeTree.tap(name, () => {
          hostCalls++;
          observe(compilation);
        });
        compilation.hooks.afterSeal.tap(name, () => {
          expect(hostCalls).toBe(1);
          expect(observations).toEqual([
            [2, true],
            [1, true],
            [1, false],
            [2, false],
            [1, true],
            [1, false],
            [2, true],
          ]);
        });
      });
    },
  ],
});
