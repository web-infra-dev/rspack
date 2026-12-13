import { defineConfig } from '@rspack/cli';
import { DefinePlugin, ProvidePlugin } from '@rspack/core';

export default [
  { usedExports: true, provide: false },
  { usedExports: false, provide: false },
  { usedExports: true, provide: true },
].map(({ usedExports, provide }) =>
  defineConfig({
    plugins: [
      provide
        ? new ProvidePlugin({
            undefined: ['./lib', 'key'],
            'undefined.extra': ['./lib', 'val'],
          })
        : new DefinePlugin({ undefined: JSON.stringify('val') }),
      new DefinePlugin({ String: '(() => "val")' }),
    ],
    optimization: { usedExports },
  }),
);
