import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const config = (index: number, concatenateModules: boolean) => ({
  mode: 'production' as const,
  output: {
    module: true,
    filename: `[name]-${index}.mjs`,
  },
  optimization: {
    minimize: false,
    concatenateModules,
  },
  module: {
    parser: {
      javascript: {
        url: 'new-url-relative' as const,
        importMeta: false,
      },
    },
    generator: {
      asset: {
        filename: `asset-${index}/[name][ext]`,
      },
    },
  },
  plugins: [new rspack.DefinePlugin({ INDEX: index })],
});

export default defineConfig([config(0, true), config(1, false)]);
