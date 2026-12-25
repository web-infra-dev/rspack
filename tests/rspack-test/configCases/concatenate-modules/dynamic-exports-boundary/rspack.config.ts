import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  optimization: {
    concatenateModules: true,
    minimize: false,
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap(
          'CheckDynamicExportsBoundary',
          (compilation) => {
            const groups = [...compilation.modules].filter(
              (m) => m instanceof ConcatenatedModule,
            );
            expect(groups).toHaveLength(1);
            expect(groups[0].rootModule.nameForCondition()).toMatch(
              /math\.js$/,
            );
            expect(groups[0].modules).toHaveLength(2);
            expect(
              groups[0].modules.some((m) =>
                m.nameForCondition()?.endsWith('increment.js'),
              ),
            ).toBe(true);
          },
        );
      },
    },
  ],
});
