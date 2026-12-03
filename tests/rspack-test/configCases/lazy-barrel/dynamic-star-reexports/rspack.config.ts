import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['development', 'production'] as const).map((mode) => ({
    mode,
    devtool: false,
    optimization: {
      sideEffects: true,
      concatenateModules: false,
      minimize: false,
    },
  })),
);
