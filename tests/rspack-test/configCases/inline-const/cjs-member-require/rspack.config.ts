import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: './index.cjs',
  optimization: {
    inlineExports: true,
  },
});
