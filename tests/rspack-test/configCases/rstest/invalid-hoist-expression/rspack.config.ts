import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  entry: ['./index.js', './cjs.cjs'],
  externals: { '@rstest/core': 'commonjs @rstest/core' },
  plugins: [
    new rspack.experiments.RstestPlugin({
      globals: true,
      hoistMockModule: true,
      injectModulePathName: true,
      importMetaPathName: false,
      manualMockRoot: import.meta.dirname,
    }),
  ],
});
