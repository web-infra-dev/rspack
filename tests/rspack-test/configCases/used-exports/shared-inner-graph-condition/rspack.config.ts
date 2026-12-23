import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  entry: {
    main: './index.js',
    other: './other.js',
  },
  output: { filename: '[name].js' },
  optimization: {
    concatenateModules: false,
    inlineExports: true,
    innerGraph: true,
    minimize: false,
    usedExports: true,
  },
});
