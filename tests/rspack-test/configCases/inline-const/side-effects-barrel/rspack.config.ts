import { defineConfig, definePlugin } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function config(
  index: number,
  { concatenateModules }: { concatenateModules: boolean },
): Configuration {
  return {
    mode: 'production',
    entry: './index.js',
    output: {
      filename: `bundle.${index}.js`,
    },
    externals: {
      fs: 'node-commonjs fs',
    },
    plugins: [
      definePlugin(function (compiler) {
        new compiler.rspack.DefinePlugin({
          BUNDLE_KEY: JSON.stringify(`__inlineConstSideEffectsBarrel_${index}`),
          CONCATENATED: JSON.stringify(concatenateModules),
        }).apply(compiler);
      }),
    ],
    optimization: {
      concatenateModules,
      inlineExports: true,
      minimize: false,
      moduleIds: 'named',
      sideEffects: true,
    },
  };
}

export default defineConfig([
  config(0, { concatenateModules: true }),
  config(1, { concatenateModules: false }),
]);
