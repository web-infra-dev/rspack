import { defineConfig, definePlugin } from '@rspack/cli';
import { sharing } from '@rspack/core';

const eagerSteps = [false, false, true, false];
let step = 0;

export default defineConfig({
  plugins: [
    definePlugin({
      apply(compiler) {
        new sharing.ProvideSharedPlugin({
          provides: {
            './shared.js': {
              shareScope: 'default',
              shareKey: 'shared-pkg',
              version: '1.0.0',
              eager: eagerSteps[step++],
            },
          },
        }).apply(compiler);
      },
    }),
  ],
});
