import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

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
                if (
                  'resource' in module &&
                  module.resource &&
                  path.basename(module.resource) === 'dep.js'
                ) {
                  expect(module.size('javascript')).toBe(1);
                  queriedBeforeBuild = true;
                }
              },
            );
            compilation.hooks.stillValidModule.tap(
              'NormalModuleSizeBeforeBuildTest',
              (module) => {
                if (
                  'resource' in module &&
                  module.resource &&
                  path.basename(module.resource) === 'dep.js'
                ) {
                  restored = true;
                }
              },
            );
            compilation.hooks.finishModules.tap(
              'NormalModuleSizeBeforeBuildTest',
              (modules) => {
                const depModule = [...modules].find(
                  (module) =>
                    'resource' in module &&
                    module.resource &&
                    path.basename(module.resource) === 'dep.js',
                );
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
