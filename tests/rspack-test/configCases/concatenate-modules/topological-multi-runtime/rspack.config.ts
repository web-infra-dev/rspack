import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  entry: { a: './a.js', b: './b.js' },
  output: { filename: '[name].js' },
  experiments: { topologicalModuleConcatenation: true },
  module: {
    rules: [{ test: /discount\.js$/, sideEffects: false }],
  },
  optimization: {
    concatenateModules: true,
    minimize: false,
    usedExports: true,
    innerGraph: true,
    splitChunks: {
      chunks: 'all',
      cacheGroups: {
        shared: {
          name: 'shared',
          test: /[\\/](price|tax|discount)\.js$/,
          enforce: true,
        },
      },
    },
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap('CheckSharedGroup', (compilation) => {
          const shared = compilation.namedChunks.get('shared')!;
          expect([...shared.runtime].sort()).toEqual(['a', 'b']);
          const groups = [
            ...compilation.chunkGraph.getChunkModulesIterable(shared),
          ].map((m) =>
            (m instanceof ConcatenatedModule ? m.modules : [m])
              .map((child) => child.nameForCondition()?.split(/[\\/]/).pop())
              .sort(),
          );
          // Both runtimes call tax, but only a uses the export that calls discount.
          expect(groups).toContainEqual(['discount.js']);
          expect(groups).toContainEqual(['price.js', 'tax.js']);
        });
      },
    },
  ],
});
