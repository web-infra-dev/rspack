import { defineConfig } from '@rspack/cli';

export default [
  { concatenateModules: false },
  { concatenateModules: true },
  { concatenateModules: false, usedExports: false },
].map((optimization) =>
  defineConfig({
    mode: 'production',
    optimization: {
      ...optimization,
      minimize: false,
      mangleExports: false,
      inlineExports: false,
    },
  }),
);
