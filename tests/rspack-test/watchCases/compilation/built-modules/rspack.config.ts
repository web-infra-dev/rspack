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
          const builtModules = compilation.builtModules;
          expect(compilation.builtModules).toBe(builtModules);
          compilation.hooks.seal.tap('test', () => {
            const expected = firstRun ? ['./foo', './index.js'] : ['./foo'];
            expect(compilation.builtModules).toBe(builtModules);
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
