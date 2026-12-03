import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  mode: 'development',
  module: {
    rules: [
      {
        test: /invalid-wildcard\.module\.css$/,
        type: 'css/module',
        parser: { pure: true },
      },
      {
        test: /invalid-custom-disabled\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          customIdents: false,
          dashedIdents: true,
        },
      },
      {
        test: /invalid-dashed-disabled\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          customIdents: true,
          dashedIdents: false,
        },
      },
    ],
  },
});
