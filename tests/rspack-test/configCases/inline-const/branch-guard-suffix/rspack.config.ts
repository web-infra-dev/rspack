import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function config(index: number, concatenateModules: boolean): Configuration {
  return {
    entry: './index.js',
    output: {
      filename: `bundle.${index}.js`,
    },
    optimization: {
      concatenateModules,
      moduleIds: 'named',
      inlineExports: true,
    },
  };
}

export default defineConfig([config(0, true), config(1, false)]);
