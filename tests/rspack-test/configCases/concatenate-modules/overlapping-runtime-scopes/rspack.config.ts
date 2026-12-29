import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  entry: { a: './a.js', b: './b.js', c: './c.js' },
  output: { filename: '[name].js' },
  optimization: {
    concatenateModules: true,
    splitChunks: false,
    minimize: false,
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap('CheckRuntimeScopes', (compilation) => {
          // The shared chunk joins {a} and {b} transitively. Only the copy
          // in {c} may be folded into its importer.
          const groups = (name: string) => {
            const chunk = compilation.namedChunks.get(name)!;
            return [
              ...compilation.chunkGraph.getChunkModulesIterable(chunk),
            ].filter((m) => m instanceof ConcatenatedModule);
          };
          for (const name of ['left', 'shared', 'right']) {
            expect(groups(name)).toHaveLength(0);
          }
          expect(groups('local')).toHaveLength(1);
        });
      },
    },
  ],
});
