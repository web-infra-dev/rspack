import { basename } from 'node:path';
import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

const chain = ['mid', 'step', 'counter'];
const publicCounter = [['mid', 'step'], ['counter']];
const cases = [
  // The same chain can be private in a and public in b.
  {
    a: 'import-counter',
    b: 'require-mid',
    groups: { a: [['import-counter', ...chain]], b: [['require-mid'], chain] },
  },
  // Both public copies of mid must leave counter accessible.
  {
    a: 'require-mid',
    b: 'require-counter',
    groups: {
      a: [['require-mid'], ...publicCounter],
      b: [['require-counter'], ...publicCounter],
    },
  },
  // Only b needs a separate counter. The private copy in a can still join.
  {
    a: 'import-mid',
    b: 'require-counter',
    groups: {
      a: [['import-mid', ...chain]],
      b: [['require-counter'], ...publicCounter],
    },
  },
  {
    a: 'empty-star-reexport',
    b: 'require-mid',
    groups: {
      a: [
        ['empty-star-reexport', ...chain],
        ['barrel'],
        ['empty'],
        ['consumer'],
      ],
      b: [['require-mid'], chain],
    },
  },
  // The edge into step originates at an inner member of the shared cycle.
  // Only b needs step to remain a public factory.
  {
    a: 'import-cycle',
    b: 'require-step',
    groups: {
      a: [['import-cycle', 'cycle', 'advance', 'step', 'counter']],
      b: [
        ['require-step', 'cycle', 'advance'],
        ['step', 'counter'],
      ],
    },
  },
  // The two paths to counter meet at the same root only in a.
  {
    a: 'import-branches',
    b: 'require-branches',
    groups: {
      a: [['import-branches', 'side', ...chain]],
      b: [['require-branches'], ['side'], ...publicCounter],
    },
  },
];

export default cases.map(({ a, b, groups }) =>
  defineConfig({
    mode: 'production',
    entry: { a: `./${a}.js`, b: `./${b}.js` },
    output: { filename: `${a}-${b}-[name].js` },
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
            for (const [name, expected] of Object.entries(groups)) {
              const chunk = compilation.namedChunks.get(name)!;
              const actual = [
                ...compilation.chunkGraph.getChunkModulesIterable(chunk),
              ].map((m) =>
                (m instanceof ConcatenatedModule ? m.modules : [m])
                  .map((child) => basename(child.nameForCondition()!, '.js'))
                  .sort(),
              );
              expect(actual).toHaveLength(expected.length);
              for (const group of expected) {
                expect(actual).toContainEqual([...group].sort());
              }
            }
          });
        },
      },
    ],
  }),
);
