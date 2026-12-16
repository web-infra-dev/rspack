import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'development',
  externals: {
    fs: 'node-commonjs fs',
    path: 'node-commonjs path',
  },
  node: {
    __dirname: false,
    __filename: false,
  },
  output: {
    cssFilename: 'bundle0.css',
  },
  module: {
    generator: {
      'css/module': {
        localIdentName: 'demo-[local]',
      },
    },
    rules: [
      {
        test: /global-wrappers\.module\.css$/,
        type: 'css/module',
        parser: { pure: false },
      },
      {
        test: /dashed-only\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: false,
          customIdents: false,
          dashedIdents: true,
        },
      },
      {
        test: /custom-only\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          customIdents: true,
          dashedIdents: false,
        },
      },
      {
        test: /disabled\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          customIdents: false,
          dashedIdents: false,
        },
      },
      {
        test: /(style|shared)\.module\.css$/,
        type: 'css/module',
        parser: { pure: true },
      },
    ],
  },
});
