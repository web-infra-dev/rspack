import { defineConfig } from '@rspack/cli';

export default defineConfig(
  ([true, 'global'] as const).flatMap((usedExports, scope) =>
    [false, true].map((concatenateModules, concatenation) => ({
      mode: 'production',
      target: 'node',
      entry: { first: './index.js', second: './index.js' },
      output: { filename: `[name].${scope * 2 + concatenation}.js` },
      optimization: {
        usedExports,
        concatenateModules,
        inlineExports: true,
        mangleExports: 'size',
        minimize: false,
      },
    })),
  ),
);
