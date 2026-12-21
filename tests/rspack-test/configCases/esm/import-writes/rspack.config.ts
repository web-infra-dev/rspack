import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].map((optimize) => ({
    module: {
      parser: { javascript: { importExportsPresence: false } },
      rules: [{ test: /strict-json\.mjs$/, sideEffects: false }],
    },
    optimization: {
      inlineExports: true,
      concatenateModules: optimize,
      minimize: optimize,
      sideEffects: optimize,
    },
  })),
);
