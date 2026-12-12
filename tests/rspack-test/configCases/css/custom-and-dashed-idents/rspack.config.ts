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
        localIdentName: 'spec-[local]',
      },
    },
    rules: [
      {
        test: /all-enabled\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          customIdents: true,
          dashedIdents: true,
        },
      },
      {
        test: /custom-only\.module\.css$/,
        type: 'css/module',
        parser: {
          customIdents: true,
          dashedIdents: false,
        },
      },
      {
        test: /dashed-only\.module\.css$/,
        type: 'css/module',
        parser: {
          customIdents: false,
          dashedIdents: true,
        },
      },
      {
        test: /both-disabled\.module\.css$/,
        type: 'css/module',
        parser: {
          customIdents: false,
          dashedIdents: false,
        },
      },
      {
        test: /global-mode\.css$/,
        type: 'css/global',
      },
      {
        test: /local-template\.module\.css$/,
        type: 'css/module',
        generator: {
          localIdentName: '[local]',
          exportsConvention: 'camel-case',
        },
        parser: {
          customIdents: true,
          dashedIdents: true,
        },
      },
    ],
  },
});
