import { basename } from 'node:path';
import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

// All three entries use the same cycle: start -> middle -> end -> start.
// The first member in each expected group is its public root.
const cases = {
  joined: ['joined.js', 'reader.js', 'start.js', 'middle.js', 'end.js'],
  single: ['middle.js', 'start.js', 'end.js'],
  partial: ['middle.js', 'end.js'],
};

export default Object.entries(cases).map(([name, expected]) =>
  defineConfig({
    mode: 'production',
    entry: `./${name}.js`,
    optimization: { concatenateModules: true, minimize: false },
    plugins: [
      {
        apply(compiler: Compiler) {
          compiler.hooks.afterCompile.tap('CheckCycleRoot', (compilation) => {
            const groups = [...compilation.modules].filter(
              (m) => m instanceof ConcatenatedModule,
            );
            expect(groups).toHaveLength(1);
            const [group] = groups;
            expect(basename(group.rootModule.nameForCondition()!)).toBe(
              expected[0],
            );
            expect(
              group.modules.map((m) => basename(m.nameForCondition()!)).sort(),
            ).toEqual([...expected].sort());
          });
        },
      },
    ],
  }),
);
