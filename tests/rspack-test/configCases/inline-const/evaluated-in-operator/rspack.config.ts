import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function config(
  index: number,
  { concatenateModules }: { concatenateModules: boolean },
): Configuration {
  return {
    entry: './index.js',
    output: {
      filename: `bundle.${index}.js`,
    },
    optimization: {
      concatenateModules,
      moduleIds: 'named',
      inlineExports: true,
      minimize: false,
    },
  };
}

export default defineConfig([
  config(0, { concatenateModules: true }),
  config(1, { concatenateModules: false }),
]);
