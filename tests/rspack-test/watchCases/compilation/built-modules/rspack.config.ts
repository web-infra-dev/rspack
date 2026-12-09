import { defineConfig, definePlugin } from '@rspack/cli';
import { type NormalModule } from '@rspack/core';

let firstRun = true;

export default defineConfig({
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.make.tap('test', (compilation) => {
          expect(compilation.builtModules.size).toBe(0);
        });
        compiler.hooks.compilation.tap('test', (compilation) => {
          const earlyBuiltModules = compilation.builtModules;
          expect(compilation.builtModules).not.toBe(earlyBuiltModules);
          compilation.hooks.finishModules.tap('test', () => {
            expect(compilation.builtModules).not.toBe(compilation.builtModules);
          });
          let cachedBuiltModules: typeof earlyBuiltModules;
          compilation.hooks.optimizeTree.tap('test', () => {
            cachedBuiltModules = compilation.builtModules;
            expect(cachedBuiltModules).not.toBe(earlyBuiltModules);
            expect(compilation.builtModules).toBe(cachedBuiltModules);
          });
          compilation.hooks.afterSeal.tap('test', () => {
            const expected = firstRun ? ['./foo', './index.js'] : ['./foo'];
            const builtModules = compilation.builtModules;
            expect(builtModules).toBe(cachedBuiltModules);
            expect(builtModules.size).toBe(expected.length);
            for (const module of compilation.modules) {
              expect(builtModules.has(module)).toBe(
                expected.includes((module as NormalModule).rawRequest),
              );
            }
            expect(
              Array.from(
                builtModules,
                (m) => (m as NormalModule).rawRequest,
              ).sort(),
            ).toEqual(expected);
            firstRun = false;
          });
        });
      },
    }),
  ],
});
