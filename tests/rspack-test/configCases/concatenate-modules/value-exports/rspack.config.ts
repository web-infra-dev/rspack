import { defineConfig } from '@rspack/cli';
import { CircularCheckRspackPlugin, sharing } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  target: 'node',
  // Exercise cycle and mutation checks even when initialization can throw.
  output: { strictModuleErrorHandling: true },
  module: { parser: { javascript: { createRequire: true } } },
  plugins: [
    // Generated modules affect export timing without adding source diagnostics.
    new CircularCheckRspackPlugin(),
    new sharing.ConsumeSharedPlugin({
      consumes: {
        'shared-back': {
          import: './shared-back.js',
          eager: true,
          requiredVersion: false,
        },
      },
    }),
  ],
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    mangleExports: false,
    minimize: true,
  },
});
