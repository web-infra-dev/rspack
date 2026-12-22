import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

const entries = [
  ['a', 'b'],
  ['a', 'direct'],
  ['a', 'require'],
  ['direct', 'require'],
];

export default entries.map(([first, second]) =>
  defineConfig({
    mode: 'production',
    entry: { a: `./${first}.js`, b: `./${second}.js` },
    output: { filename: `${first}-${second}-[name].js` },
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
              const entry = name === 'a' ? first : second;
              if (second !== 'require') {
                expect(groups).toEqual([
                  [`${entry}.js`, 'counter.js', 'mid.js', 'step.js'].sort(),
                ]);
              } else if (first === 'direct') {
                // Keeping mid + step for require() also keeps their dependency
                // outside the entry, even though it imports counter directly.
                expect(groups).toHaveLength(3);
                expect(groups).toContainEqual(['mid.js', 'step.js']);
                expect(groups).toContainEqual(['counter.js']);
              } else {
                expect(groups).toHaveLength(2);
                expect(groups).toContainEqual([
                  'counter.js',
                  'mid.js',
                  'step.js',
                ]);
              }
            }
          });
        },
      },
    ],
  }),
);
