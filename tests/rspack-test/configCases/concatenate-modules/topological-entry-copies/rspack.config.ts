import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default ['b', 'require'].map((second) =>
  defineConfig({
    mode: 'production',
    entry: { a: './a.js', b: `./${second}.js` },
    output: { filename: `${second}-[name].js` },
    optimization: {
      concatenateModules: true,
      splitChunks: false,
      minimize: false,
    },
    plugins: [
      {
        apply(compiler: Compiler) {
          compiler.hooks.afterCompile.tap('CheckEntryCopies', (compilation) => {
            for (const name of ['a', 'b']) {
              const chunk = compilation.namedChunks.get(name)!;
              const groups = [
                ...compilation.chunkGraph.getChunkModulesIterable(chunk),
              ].map((m) =>
                (m instanceof ConcatenatedModule ? m.modules : [m])
                  .map((child) =>
                    child.nameForCondition()?.split(/[\\/]/).pop(),
                  )
                  .sort(),
              );
              if (second === 'require') {
                // A root kept for require() must not also move into entry a.
                expect(groups).toHaveLength(2);
                expect(groups).toContainEqual(['counter.js', 'mid.js']);
              } else {
                expect(groups).toEqual([
                  [`${name}.js`, 'counter.js', 'mid.js'],
                ]);
              }
            }
          });
        },
      },
    ],
  }),
);
