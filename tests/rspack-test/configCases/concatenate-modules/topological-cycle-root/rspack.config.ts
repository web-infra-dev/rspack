import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default ['single', 'split', 'partial'].map((name) =>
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
            if (name === 'split') {
              expect(groups).toHaveLength(0);
              return;
            }
            const [root, inner] =
              name === 'single'
                ? ['even.js', 'odd.js']
                : ['middle.js', 'end.js'];
            expect(groups).toHaveLength(1);
            expect(
              groups[0].rootModule.nameForCondition()?.endsWith(root),
            ).toBe(true);
            expect(groups[0].modules).toHaveLength(2);
            expect(
              groups[0].modules.some((m) =>
                m.nameForCondition()?.endsWith(inner),
              ),
            ).toBe(true);
          });
        },
      },
    ],
  }),
);
