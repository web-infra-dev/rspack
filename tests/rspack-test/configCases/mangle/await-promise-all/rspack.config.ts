import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['size', false] as const).map((mangleExports) => ({
    mode: 'production' as const,
    output: {
      chunkFilename: mangleExports
        ? 'mangled-[name].js'
        : 'unmangled-[name].js',
    },
    optimization: {
      concatenateModules: false,
      mangleExports,
      minimize: false,
      usedExports: true,
    },
  })),
);
