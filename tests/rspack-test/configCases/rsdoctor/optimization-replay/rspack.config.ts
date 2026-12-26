import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack, type Compilation, type Compiler } from '@rspack/core';

function observe(compilation: Compilation) {
  const modules = [...compilation.chunks].flatMap((chunk) =>
    compilation.chunkGraph
      .getChunkModules(chunk)
      .map((m) => m.nameForCondition()),
  );
  return [
    modules.filter((file) => file?.endsWith('shared.js')).length,
    modules.includes(path.join(compilation.compiler.context, 'init.js')),
  ];
}

function emittedGraph(compilation: Compilation) {
  return [...compilation.chunks].map((chunk) => ({
    id: chunk.id,
    files: [...chunk.files],
    modules: compilation.chunkGraph
      .getChunkModules(chunk)
      .map((m) => m.identifier())
      .sort(),
  }));
}

export default defineConfig({
  mode: 'production',
  entry: './index.js',
  incremental: false,
  optimization: {
    concatenateModules: true,
    splitChunks: {
      chunks: 'all',
      minSize: 30000,
      cacheGroups: {
        shared: { test: /shared\.js$/, minChunks: 2 },
      },
    },
  },
  plugins: [
    (compiler: Compiler) => {
      const name = 'ReplayTest';
      let host: ReturnType<typeof emittedGraph> | undefined;
      let calls = 0;
      let concatenated = 0;
      const observations: ReturnType<typeof observe>[] = [];
      const hooks =
        rspack.experiments.RsdoctorPlugin.getCompilerHooks(compiler);
      expect(rspack.experiments.RsdoctorPlugin.getCompilerHooks(compiler)).toBe(
        hooks,
      );
      compiler.hooks.thisCompilation.tap(name, (compilation) => {
        host = undefined;
        calls = 0;
        observations.length = 0;
        compilation.hooks.optimizeTree.tap(name, () => {
          calls++;
          expect(observe(compilation)).toEqual([2, true]);
        });
        compilation.hooks.afterSeal.tap(name, () => {
          expect(observations).toHaveLength(0);
        });
      });
      compiler.hooks.afterEmit.tap(name, (compilation) => {
        expect(observations).toHaveLength(0);
        host = emittedGraph(compilation);
        concatenated = [...compilation.modules].filter(
          (m) => m instanceof rspack.ConcatenatedModule,
        ).length;
        expect(concatenated).toBeGreaterThan(0);
      });
      hooks.optimizationTrial.tapPromise(name, async (compilation, timings) => {
        expect(host).toBeDefined();
        expect(
          [...compilation.modules].some(
            (m) => m instanceof rspack.ConcatenatedModule,
          ),
        ).toBe(false);
        observations.push(observe(compilation));
        const init = path.join(compiler.context, 'init.js');
        switch (observations.length) {
          case 1:
            expect(timings.snapshot).toBeGreaterThan(0);
            return { minSize: 1 };
          case 2:
            expect(timings.snapshot).toBe(0);
            expect(timings.treeShaking).toBe(0);
            expect(timings.buildChunkGraph).toBe(0);
            return { pure: [init], minSize: 1 };
          case 3:
            return { pure: [init], minSize: 30000 };
          case 4:
            expect(timings.buildChunkGraph).toBe(0);
            return { minSize: 1 };
          case 5:
            return { pure: [init], minSize: 1 };
          default:
            return undefined;
        }
      });
      compiler.hooks.done.tap(name, (stats) => {
        expect(calls).toBe(1);
        expect(observations).toEqual([
          [2, true],
          [1, true],
          [1, false],
          [2, false],
          [1, true],
          [1, false],
        ]);
        expect(emittedGraph(stats.compilation)).toEqual(host);
        expect(
          [...stats.compilation.modules].filter(
            (m) => m instanceof rspack.ConcatenatedModule,
          ),
        ).toHaveLength(concatenated);
      });
    },
  ],
});
