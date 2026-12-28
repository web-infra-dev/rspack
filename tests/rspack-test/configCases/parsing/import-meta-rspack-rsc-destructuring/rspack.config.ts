import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';

export default defineConfig({
  entry: {
    main: { import: './index.js', layer: experiments.rsc.Layers.rsc },
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const name = 'CheckRscDependencies';
        compiler.hooks.compilation.tap(name, (compilation) => {
          compilation.hooks.finishModules.tap(name, () => {
            const entry = compilation.entries.get('main')!;
            const module = compilation.moduleGraph.getModule(
              entry.dependencies[0],
            )!;
            const dependencies = module.dependencies.filter(
              (dep) => dep.type === 'import.meta.rspackRsc',
            );
            expect(dependencies).toHaveLength(1);
          });
        });
      },
    }),
  ],
});
