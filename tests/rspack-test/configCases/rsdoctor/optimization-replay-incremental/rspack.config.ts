import { defineConfig } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';

export default defineConfig({
  mode: 'development',
  entry: {},
  incremental: { buildModuleGraph: false },
  plugins: [
    (compiler: Compiler) => {
      rspack.experiments.RsdoctorPlugin.getCompilerHooks(
        compiler,
      ).optimizationTrial.tapPromise('ReplayTest', async () => undefined);
    },
  ],
});
