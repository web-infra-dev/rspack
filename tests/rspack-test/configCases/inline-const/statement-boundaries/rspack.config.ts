import type { Configuration } from '@rspack/core';

const config: Configuration = {
  mode: 'production',
  target: 'node',
  entry: './index.mjs',
  optimization: {
    inlineExports: true,
    minimize: false,
  },
};

export default [
  {
    ...config,
    optimization: { ...config.optimization, concatenateModules: true },
  },
  {
    ...config,
    optimization: { ...config.optimization, concatenateModules: false },
  },
  {
    ...config,
    output: {
      filename: 'bundle2.mjs',
      module: true,
      library: { type: 'modern-module' },
    },
  },
] satisfies Configuration[];
