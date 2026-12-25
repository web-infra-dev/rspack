import { basename } from 'node:path';
import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

const cases = [
  ['direct', 'b'],
  ['direct', 'require'],
  ['require', 'partial'],
  ['b', 'partial'],
  ['star', 'require'],
  ['diamond', 'separate'],
];

export default cases.map(([first, second]) =>
  defineConfig({
    mode: 'production',
    entry: {
      a: `./${first}.js`,
      b: `./${second}.js`,
    },
    output: { filename: `${first}-${second}-[name].js` },
    module: { rules: [{ test: /empty\.js$/, sideEffects: true }] },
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
                  .map((child) => basename(child.nameForCondition()!))
                  .sort(),
              );
              if (first === 'diamond') {
                // step follows mid in both runtimes. Its import of counter
                // meets the other path at the entry in a, but not in b.
                if (name === 'a') {
                  expect(groups).toEqual([
                    [
                      'counter.js',
                      'diamond.js',
                      'mid.js',
                      'side.js',
                      'step.js',
                    ],
                  ]);
                } else {
                  expect(groups).toHaveLength(4);
                  expect(groups).toContainEqual(['mid.js', 'step.js']);
                  expect(groups).toContainEqual(['counter.js']);
                }
              } else if (first === 'star' && name === 'a') {
                expect(groups).toContainEqual(['barrel.js']);
                expect(groups).toContainEqual(['empty.js']);
              } else if (first === 'b' && name === 'a') {
                // Only the other runtime requires mid. This entry can still
                // absorb the entire chain, including its own counter.
                expect(groups).toEqual([
                  ['b.js', 'counter.js', 'mid.js', 'step.js'],
                ]);
              } else if (second === 'partial') {
                // All public copies of mid must agree on the boundary at
                // counter, which partial also requires directly.
                expect(groups).toHaveLength(3);
                expect(groups).toContainEqual(['mid.js', 'step.js']);
                expect(groups).toContainEqual(['counter.js']);
              } else if (second === 'require' && name === 'b') {
                // Only this runtime needs mid as a public factory.
                expect(groups).toHaveLength(2);
                expect(groups).toContainEqual(['require.js']);
                expect(groups).toContainEqual([
                  'counter.js',
                  'mid.js',
                  'step.js',
                ]);
              } else {
                const entry = name === 'a' ? 'direct.js' : 'b.js';
                expect(groups).toEqual([
                  [entry, 'counter.js', 'mid.js', 'step.js'].sort(),
                ]);
              }
            }
          });
        },
      },
    ],
  }),
);
