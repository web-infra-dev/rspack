import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { sharing } from '@rspack/core';

const aliases = ['old-alias', 'old-alias', 'new-alias'];
let step = 0;

export default defineConfig({
  plugins: [
    definePlugin({
      apply(compiler) {
        const currentStep = step++;
        const alias = aliases[currentStep];
        compiler.options.resolve.alias = {
          [alias]: path.join(compiler.context, 'shared.js'),
        };
        new sharing.ConsumeSharedPlugin({
          consumes: {
            'shared-pkg': {
              import: alias,
              requiredVersion: false,
            },
          },
        }).apply(compiler);

        let reused = false;
        compiler.hooks.compilation.tap(
          'ConsumeSharedFallbackSwitch',
          (compilation) => {
            compilation.hooks.stillValidModule.tap(
              'ConsumeSharedFallbackSwitch',
              (module) => {
                if (module.identifier().startsWith('consume shared module (')) {
                  reused = true;
                }
              },
            );
          },
        );
        compiler.hooks.done.tap('ConsumeSharedFallbackSwitch', (stats) => {
          expect(stats.hasErrors()).toBe(false);
          expect(reused).toBe(currentStep === 1);
        });
      },
    }),
  ],
});
