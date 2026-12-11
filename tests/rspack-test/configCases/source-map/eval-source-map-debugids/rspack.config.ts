import { defineConfig } from '@rspack/cli';

export default defineConfig({
  devtool: 'eval-source-map-debugids',
  optimization: {
    moduleIds: 'deterministic',
  },
});
