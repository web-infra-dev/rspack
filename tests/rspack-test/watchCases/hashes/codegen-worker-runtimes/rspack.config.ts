import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  target: 'web',
  entry: './index.js',
  incremental: true,
  optimization: {
    concatenateModules: false,
    splitChunks: false,
    usedExports: true,
  },
  plugins: [
    definePlugin((compiler) => {
      let step = 0;
      let workerRuntime: string;
      compiler.hooks.thisCompilation.tap('WorkerRuntimes', (compilation) => {
        compilation.hooks.processAssets.tap('WorkerRuntimes', () => {
          const { chunkGraph, codeGenerationResults: results } = compilation;
          const modules = [...compilation.modules];
          const shared = modules.find((m) =>
            /[\\/]shared\.js$/.test(m.identifier()),
          )!;
          const stable = modules.find((m) =>
            /[\\/]stable\.js$/.test(m.identifier()),
          )!;
          const main = results.get(shared, 'main');
          expect(results.get(stable, 'main')).toBeTruthy();
          if (step === 1) {
            const chunks = [...chunkGraph.getModuleChunksIterable(shared)];
            workerRuntime = chunks
              .flatMap((chunk) => [...chunk.runtime])
              .find((runtime) => runtime !== 'main')!;
            expect(workerRuntime).toBeDefined();
            // Different used exports produce separate codegen jobs for one module.
            expect(chunkGraph.getModuleHash(shared, workerRuntime)).not.toBe(
              chunkGraph.getModuleHash(shared, 'main'),
            );
            expect(
              results
                .get(shared, workerRuntime)
                .sources.get('javascript')!
                .source(),
            ).not.toEqual(main.sources.get('javascript')!.source());
            expect(() => results.get(stable, workerRuntime)).toThrow(
              'Available runtimes',
            );
          } else if (step === 2) {
            expect(() => results.get(shared, workerRuntime)).toThrow(
              'Available runtimes',
            );
          }
          step++;
        });
      });
    }),
  ],
});
