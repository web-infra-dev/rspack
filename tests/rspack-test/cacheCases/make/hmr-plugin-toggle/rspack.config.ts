import { definePlugin } from '@rspack/cli';
import { type RspackOptions, rspack } from '@rspack/core';

// Each step is a new compiler which shares the same persistent cache.
const steps = [true, false, true];
let step = 0;

export default ({ config }: { config: RspackOptions }) => {
  // The cache case runner enables HMR by default, this case toggles it itself.
  config.plugins = [];

  return {
    mode: 'development',
    cache: { type: 'persistent' },
    plugins: [
      definePlugin({
        apply(compiler) {
          if (steps[step++]) {
            new rspack.HotModuleReplacementPlugin().apply(compiler);
          }
        },
      }),
    ],
  };
};
