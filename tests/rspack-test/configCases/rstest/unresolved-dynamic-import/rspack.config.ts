import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  optimization: { emitOnErrors: true },
  plugins: [
    new rspack.experiments.RstestPlugin({
      hoistMockModule: true,
      importMetaPathName: false,
      injectModulePathName: false,
      manualMockRoot: import.meta.dirname,
    }),
  ],
});
