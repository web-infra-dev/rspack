import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  devtool: 'source-map',
  node: {
    __filename: false,
  },
  output: {
    devtoolModuleFilenameTemplate: '[resource-path]',
  },
  module: {
    rules: [
      {
        // Like babel-loader, which reads the inline source map written by `tsc`.
        test: /same-directory\.js$/,
        use: ['builtin:swc-loader', { loader: './loader.mjs' }],
      },
      {
        // The same with `outDir`.
        test: /other-directory\.js$/,
        use: [
          'builtin:swc-loader',
          { loader: './loader.mjs', options: { sourceRoot: '../src' } },
        ],
      },
    ],
  },
});
