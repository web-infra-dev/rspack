import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['size', 'deterministic'] as const).map((mangleExports) => ({
    optimization: {
      mangleExports,
      usedExports: true,
      providedExports: true,
    },
  })),
);
