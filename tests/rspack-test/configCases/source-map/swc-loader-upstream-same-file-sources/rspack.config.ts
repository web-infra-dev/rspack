import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  devtool: 'source-map',
  node: {
    __filename: false,
  },
  externals: {
    'source-map': 'commonjs source-map',
  },
  module: {
    rules: [
      {
        test: /(app|card)\.vue$/,
        type: 'javascript/auto',
        use: ['builtin:swc-loader', './loader.mjs'],
      },
      {
        // babel-loader creates a source map for the compiled template.
        test: /(dialog|setup)\.vue$/,
        type: 'javascript/auto',
        use: ['builtin:swc-loader', 'babel-loader', './loader.mjs'],
      },
    ],
  },
});
