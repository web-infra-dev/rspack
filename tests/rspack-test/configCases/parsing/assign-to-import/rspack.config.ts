import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].map((concatenateModules) => ({
    module: { parser: { javascript: { createRequire: true } } },
    optimization: { concatenateModules, emitOnErrors: true },
  })),
);
