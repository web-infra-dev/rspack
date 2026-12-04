import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function createConfig(
  index: number,
  concatenateModules: boolean,
): Configuration {
  return {
    entry: './index.js',
    output: {
      filename: `bundle.${index}.js`,
    },
    optimization: {
      concatenateModules,
      usedExports: true,
      providedExports: true,
      sideEffects: true,
      innerGraph: true,
      mangleExports: 'deterministic',
    },
  };
}

export default defineConfig([createConfig(0, true), createConfig(1, false)]);
