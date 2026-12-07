import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const externalsSteps = [['a,b'], ['a,b'], ['a', 'b']];
let step = 0;

export default defineConfig({
  output: {
    enabledLibraryTypes: ['umd'],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const currentStep = step++;
        compiler.options.externals = externalsSteps[currentStep];
        compiler.options.lazyCompilation = {
          entries: false,
          imports: true,
          client: path.join(compiler.context, 'client.js'),
        };
        rspack.lazyCompilationMiddleware(compiler);

        let proxyReused = false;
        compiler.hooks.compilation.tap(
          'LazyExternalsEtagTest',
          (compilation) => {
            compilation.hooks.stillValidModule.tap(
              'LazyExternalsEtagTest',
              (module) => {
                if (module.identifier().startsWith('lazy-compilation-proxy|')) {
                  proxyReused = true;
                }
              },
            );
          },
        );
        compiler.hooks.done.tap('LazyExternalsEtagTest', (stats) => {
          expect(stats.hasErrors()).toBe(false);
          expect(proxyReused).toBe(currentStep === 1);
          const externalIds = [...stats.compilation.modules]
            .map((module) => module.identifier())
            .filter((id) => id.startsWith('external '))
            .sort();
          expect(externalIds).toEqual(
            currentStep < 2
              ? ['external commonjs2 "a,b"']
              : ['external commonjs2 "a"', 'external commonjs2 "b"'],
          );
        });
      },
    }),
  ],
});
