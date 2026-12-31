import { defineConfig, definePlugin } from '@rspack/cli';

let extractShared = false;
const sharedPath = /[\\/]shared\.js$/;

export default defineConfig({
  entry: { a: './a.js', b: './b.js' },
  output: { filename: '[name].js' },
  incremental: true,
  optimization: {
    mergeDuplicateChunks: false,
    splitChunks: {
      cacheGroups: {
        default: false,
        defaultVendors: false,
        shared: {
          test: (module) =>
            extractShared && sharedPath.test(module.identifier()),
          chunks: (chunk) => chunk.name === 'x' || chunk.name === 'z',
          minChunks: 2,
          enforce: true,
          reuseExistingChunk: true,
        },
      },
    },
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap('RuntimeHashes', (compilation) => {
        compilation.hooks.processAssets.tap('RuntimeHashes', () => {
          const shared = [...compilation.modules].find((module) =>
            sharedPath.test(module.identifier()),
          )!;
          const { chunkGraph, codeGenerationResults } = compilation;
          const chunks = [...chunkGraph.getModuleChunksIterable(shared)];
          expect(chunks.map((chunk) => chunk.name).sort()).toEqual(
            extractShared ? ['x', 'y'] : ['x', 'y', 'z'],
          );
          // Both x and y keep runtime {a, b}. Only z contributes runtime {a}.
          expect(
            chunkGraph.getModuleHash(shared, new Set(['a', 'b'])),
          ).toBeTruthy();
          const hash = chunkGraph.getModuleHash(shared, 'a');
          if (extractShared) {
            expect(hash).toBeNull();
            expect(() => codeGenerationResults.get(shared, 'a')).toThrow(
              'with runtime ["a"]. Available runtimes: [["a", "b"]]',
            );
            expect(() => codeGenerationResults.get(shared, 'a_b')).toThrow(
              'Runtime ["a_b"] contains an unknown name',
            );
          } else {
            expect(hash).toBeTruthy();
            expect(codeGenerationResults.get(shared, 'a')).toBeTruthy();
          }
          extractShared = true;
        });
      });
    }),
  ],
});
