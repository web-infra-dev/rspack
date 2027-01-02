import { defineConfig } from '@rspack/cli';
import type { RspackOptions } from '@rspack/core';

// Two error messages and three detail lines on the first error.
export default defineConfig(
  [4, 5].map<RspackOptions>((errorsSpace) => ({
    entry: './loader.cts!./index.ts',
    mode: 'production',
    stats: {
      errors: true,
      errorsSpace,
    },
  })),
);
