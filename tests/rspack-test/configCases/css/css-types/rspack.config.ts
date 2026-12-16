import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'development',
  module: {
    rules: [
      {
        test: /\.css$/i,
        type: 'css',
      },
      {
        test: /\.local\.css$/i,
        type: 'css/module',
      },
      {
        test: /\.global\.css$/i,
        type: 'css/global',
        oneOf: [
          {
            resourceQuery: /^\?default$/,
            parser: { namedExports: false },
          },
          {
            resourceQuery: /^\?text$/,
            parser: { exportType: 'text' },
          },
        ],
      },
      {
        test: /\.global\.css$/i,
        resourceQuery: /^\?nested$/,
        type: 'css/module',
        parser: { exportType: 'text' },
        rules: [{ type: 'css/global' }],
      },
      {
        test: /\.auto\.css$/i,
        type: 'css/auto',
      },
      {
        test: /\.modules\.css$/i,
        type: 'css/auto',
      },
    ],
  },
});
