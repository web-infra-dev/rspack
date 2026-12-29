import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].map((concatenateModules) => ({
    optimization: { concatenateModules, emitOnErrors: true },
  })),
);
