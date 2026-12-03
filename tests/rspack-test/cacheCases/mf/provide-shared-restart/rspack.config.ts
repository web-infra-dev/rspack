import { defineConfig } from '@rspack/cli';
import { sharing } from '@rspack/core';

export default defineConfig({
  cache: { type: 'persistent' },
  plugins: [
    new sharing.SharePlugin({
      shared: {
        'shared-value': {
          eager: true,
          singleton: true,
          requiredVersion: '1.2.3',
        },
      },
    }),
  ],
});
