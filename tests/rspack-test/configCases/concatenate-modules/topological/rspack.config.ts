import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  experiments: { topologicalModuleConcatenation: true },
  module: {
    rules: [{ test: /\.txt$/, type: 'asset/resource' }],
  },
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    minimize: false,
    splitChunks: false,
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap(
          'CheckTopologicalGroups',
          (compilation) => {
            const groups = [...compilation.modules]
              .filter((m) => m instanceof ConcatenatedModule)
              .map((m) =>
                m.modules.map((child) =>
                  child.nameForCondition()?.split(/[\\/]/).pop(),
                ),
              );
            expect(groups).toContainEqual(
              expect.arrayContaining([
                'index.js',
                'left.js',
                'right.js',
                'counter.js',
                'even.js',
                'odd.js',
              ]),
            );
            // The async consumer still needs the shared module's factory.
            expect(groups.flat()).not.toContain('shared.js');
          },
        );
      },
    },
  ],
});
