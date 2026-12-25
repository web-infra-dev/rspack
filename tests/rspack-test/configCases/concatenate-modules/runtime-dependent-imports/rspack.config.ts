import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default [true, false].map((extract) =>
  defineConfig({
    mode: 'production',
    entry: { a: './a.js', b: './b.js' },
    output: { filename: extract ? '[name].js' : 'local-[name].js' },
    module: {
      rules: [{ test: /discount\.js$/, sideEffects: false }],
    },
    optimization: {
      concatenateModules: true,
      minimize: false,
      usedExports: true,
      innerGraph: true,
      splitChunks: extract && {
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
          compiler.hooks.afterCompile.tap('CheckGroups', (compilation) => {
            const groups = (name: string) => {
              const chunk = compilation.namedChunks.get(name)!;
              return [
                ...compilation.chunkGraph.getChunkModulesIterable(chunk),
              ].map((m) =>
                (m instanceof ConcatenatedModule ? m.modules : [m])
                  .map((child) =>
                    child.nameForCondition()?.split(/[\\/]/).pop(),
                  )
                  .sort(),
              );
            };
            if (extract) {
              const shared = compilation.namedChunks.get('shared')!;
              expect([...shared.runtime].sort()).toEqual(['a', 'b']);
              expect(groups('shared')).toHaveLength(2);
              expect(groups('shared')).toContainEqual(['discount.js']);
              expect(groups('shared')).toContainEqual(['price.js', 'tax.js']);
            } else {
              // Only a uses sale. Its local copy of price can absorb discount.
              expect(groups('a')).toEqual([
                ['a.js', 'discount.js', 'price.js', 'tax.js'],
              ]);
              expect(groups('b')).toEqual([['b.js', 'price.js', 'tax.js']]);
            }
          });
        },
      },
    ],
  }),
);
