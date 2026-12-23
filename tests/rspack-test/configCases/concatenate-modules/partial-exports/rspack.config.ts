import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  output: { strictModuleErrorHandling: false },
  optimization: {
    concatenateModules: true,
    inlineExports: false,
  },
});
