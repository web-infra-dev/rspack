import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'web',
  devtool: false,
  module: {
    rules: [
      {
        test: /\.module\.css$/,
        type: 'css/module',
        oneOf: [
          {
            resourceQuery: /^\?inline$/,
            parser: {
              exportType: 'text',
            },
          },
          {
            resourceQuery: /^\?hash-local(?:-regular)?$/,
            generator: {
              localIdentName: '[local]-[hash]',
            },
          },
          {
            resourceQuery: /^\?q$/,
            resourceFragment: /^#f$/,
            generator: {
              localIdentName: '[file][query][fragment]__[local]',
            },
          },
          {},
        ],
      },
      {
        mimetype: 'text/css',
        type: 'css/module',
      },
      {
        resourceQuery: /^\?virtual-[ab]$/,
        type: 'css/module',
      },
    ],
  },
});
