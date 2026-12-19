import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /index\.js$/,
        type: 'javascript/auto',
        parser: { dynamicImportMode: 'eager' },
        rules: [{ type: 'javascript/esm', parser: {} }],
      },
      {
        test: /style\.css$/,
        type: 'css/module',
        parser: { exportType: 'text', url: true },
        oneOf: [{ type: 'css/global', parser: { url: false } }],
      },
      {
        test: /data\.json$/,
        type: 'json',
        parser: { parse: () => ({ source: 'parent' }) },
      },
      {
        test: /data\.json$/,
        type: 'json',
        parser: { exportsDepth: 1 },
      },
      {
        resourceQuery: /override/,
        type: 'json',
        parser: { parse: () => ({ source: 'child' }) },
      },
    ],
  },
});
