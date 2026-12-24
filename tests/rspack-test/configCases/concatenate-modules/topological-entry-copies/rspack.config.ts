import { basename } from 'node:path';
import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default ['b', 'require', 'partial'].map((second) =>
  defineConfig({
    mode: 'production',
    entry: {
      a: second === 'partial' ? './require.js' : './direct.js',
      b: `./${second}.js`,
    },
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
                  .map((child) => basename(child.nameForCondition()!))
                  .sort(),
              );
              if (second !== 'b') {
                // Both copies of mid must agree on whether to absorb counter.
                // A direct consumer in either entry needs the original factory.
                expect(groups).toHaveLength(3);
                expect(groups).toContainEqual(['mid.js', 'step.js']);
                expect(groups).toContainEqual(['counter.js']);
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
