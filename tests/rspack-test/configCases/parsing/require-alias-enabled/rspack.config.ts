import { defineConfig } from '@rspack/cli';

export default defineConfig({
  optimization: {
    moduleIds: 'deterministic',
  },
  externals: {
    fs: 'node-commonjs fs',
    path: 'node-commonjs path',
  },
  module: {
    parser: {
      javascript: {
        requireAlias: true,
      },
    },
  },
});
