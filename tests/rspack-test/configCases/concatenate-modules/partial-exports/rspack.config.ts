import { defineConfig } from '@rspack/cli';

const common = defineConfig({
  mode: 'production',
  optimization: {
    concatenateModules: true,
    inlineExports: false,
  },
});

export default defineConfig([
  common,
  {
    ...common,
    entry: './strict.js',
    output: { strictModuleErrorHandling: true },
  },
]);
