import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  mode: 'development',
  entry: {},
  incremental: { buildModuleGraph: false },
  plugins: [
    new rspack.experiments.RsdoctorPlugin({
      onOptimizationTrial: async () => undefined,
    }),
  ],
});
