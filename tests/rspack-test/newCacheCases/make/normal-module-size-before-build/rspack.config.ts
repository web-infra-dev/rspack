import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule, type Module } from '@rspack/core';

function isDepModule(module: Module) {
  return (
    module instanceof NormalModule &&
    path.basename(module.resource) === 'dep.js'
  );
}

let step = 0;

export default defineConfig({
  plugins: [
    definePlugin({
      apply(compiler) {
        const currentStep = step++;
        let queriedBeforeBuild = false;
        let restored = false;

        compiler.hooks.compilation.tap(
          'NormalModuleSizeBeforeBuildTest',
          (compilation) => {
            compilation.hooks.buildModule.tap(
              'NormalModuleSizeBeforeBuildTest',
              (module) => {
                if (isDepModule(module)) {
                  expect(module.size('javascript')).toBe(1);
                  queriedBeforeBuild = true;
                }
              },
            );
            compilation.hooks.stillValidModule.tap(
              'NormalModuleSizeBeforeBuildTest',
              (module) => {
                if (isDepModule(module)) {
                  restored = true;
                }
              },
            );
            compilation.hooks.finishModules.tap(
              'NormalModuleSizeBeforeBuildTest',
              (modules) => {
                const depModule = [...modules].find(isDepModule);
                expect(depModule).toBeDefined();
                expect(depModule!.size('javascript')).toBeGreaterThan(200);
              },
            );
          },
        );

        compiler.hooks.done.tap('NormalModuleSizeBeforeBuildTest', (stats) => {
          expect(stats.hasErrors()).toBe(false);
          expect(queriedBeforeBuild).toBe(currentStep === 0);
          expect(restored).toBe(currentStep === 1);
        });
      },
    }),
  ],
});
