import { defineConfig } from '@rspack/cli';
import { ConcatenatedModule, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  experiments: { graphModuleConcatenation: true },
  module: {
    rules: [{ test: /\.txt$/, type: 'asset/resource' }],
  },
  optimization: {
    concatenateModules: true,
    minimize: false,
    splitChunks: { minSize: 0 },
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.afterCompile.tap('CheckGraphEntries', (compilation) => {
          const groups = [...compilation.modules]
            .filter((m) => m instanceof ConcatenatedModule)
            .map((m) =>
              m.modules
                .map((child) => child.nameForCondition()?.split(/[\\/]/).pop())
                .sort(),
            );
          expect(groups).toContainEqual(['a.js', 'b.js', 'parent.js']);
          expect(groups.flat()).not.toContain('asset.txt');
          expect(groups.flat()).not.toContain('before.js');
          expect(groups.flat()).not.toContain('after.js');
        });
      },
    },
  ],
});
