import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default ['single', 'split'].map((name) =>
  defineConfig({
    mode: 'production',
    entry: `./${name}.js`,
    optimization: {
      concatenateModules: true,
      minimize: false,
      splitChunks: false,
    },
    plugins: [
      {
        apply(compiler: Compiler) {
          compiler.hooks.afterCompile.tap('CheckCycleRoot', (compilation) => {
            const groups = [...compilation.modules].filter(
              (m) => m instanceof ConcatenatedModule,
            );
            if (name === 'single') {
              expect(groups).toHaveLength(1);
              expect(groups[0].rootModule.nameForCondition()).toMatch(
                /even\.js$/,
              );
              expect(groups[0].modules).toHaveLength(2);
              expect(
                groups[0].modules.some((m) =>
                  m.nameForCondition()?.endsWith('odd.js'),
                ),
              ).toBe(true);
            } else {
              expect(groups).toHaveLength(0);
            }
          });
        },
      },
    ],
  }),
);
