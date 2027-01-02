import { defineConfig } from '@rspack/cli';

const targets = [
  ['browserslist:chrome 79', 'browserslist:last 1 and_chr version'],
  ['browserslist:firefox 72', 'browserslist:last 1 and_ff version'],
] as const;

export default defineConfig(
  targets
    .flatMap((pair) => [[...pair], [...pair].reverse()])
    .map((target) => ({
      target,
      module: {
        rules: [
          { test: /\.js$/, use: 'builtin:swc-loader' },
          {
            test: /\.css$/,
            type: 'asset/source',
            use: 'builtin:lightningcss-loader',
          },
        ],
      },
    })),
);
