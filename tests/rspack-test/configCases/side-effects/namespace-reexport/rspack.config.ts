import { defineConfig } from '@rspack/cli';

export default defineConfig({
  experiments: {
    deferImport: true,
  },
  optimization: {
    sideEffects: true,
    innerGraph: true,
    usedExports: true,
  },
});
