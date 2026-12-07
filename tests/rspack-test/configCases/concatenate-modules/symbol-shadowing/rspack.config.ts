import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'web',
  entry: './entry.mjs',
  output: {
    filename: 'bundle.cjs',
    library: { type: 'commonjs2' },
  },
  optimization: {
    concatenateModules: true,
    minimize: false,
  },
});
