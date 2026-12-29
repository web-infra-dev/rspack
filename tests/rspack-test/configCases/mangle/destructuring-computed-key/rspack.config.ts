import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['size', 'deterministic'] as const).map((mangleExports) => ({
    mode: 'production',
    optimization: {
      mangleExports,
      minimize: true,
    },
  })),
);
