import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [true, false].map((concatenateModules) => ({
    mode: 'production',
    module: {
      rules: [{ test: /auto\.js$/, type: 'javascript/auto' }],
    },
    optimization: { concatenateModules },
  })),
);
