import { defineConfig } from '@rspack/cli';
import { sharing } from '@rspack/core';

const { ProvideSharedPlugin } = sharing;

export default defineConfig({
  lazyCompilation: {
    entries: false,
  },
  plugins: [
    new ProvideSharedPlugin({
      provides: ['lazy-pkg'],
    }),
  ],
});
