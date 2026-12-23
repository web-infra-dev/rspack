import { defineConfig } from '@rspack/cli';

export default defineConfig({
  incremental: true,
  optimization: { providedExports: true, usedExports: true },
  module: { parser: { json: { exportsDepth: 5 } } },
});
