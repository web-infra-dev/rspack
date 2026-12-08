import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const variants = [
  {
    name: 'development',
    mode: 'development' as const,
    minimize: false,
    rules: [
      {
        test: /\.css$/,
        oneOf: [
          {
            test: /camel\.module\.css$/,
            type: 'css/auto',
            generator: {
              exportsConvention: 'camel-case-only' as const,
            },
          },
          {
            type: 'css/auto',
          },
        ],
      },
    ],
  },
  {
    name: 'production',
    mode: 'production' as const,
    minimize: true,
    rules: [
      {
        test: /\.css$/,
        oneOf: [
          {
            test: /target\.module\.css$/,
            type: 'css/auto',
            generator: {
              localIdentName: 'target-[local]',
            },
          },
          {
            test: /camel\.module\.css$/,
            type: 'css/auto',
            generator: {
              exportsConvention: 'camel-case-only' as const,
              localIdentName: 'camel-[local]',
            },
          },
          {
            test: /consumer\.module\.css$/,
            type: 'css/auto',
            generator: {
              localIdentName: 'consumer-[local]',
            },
          },
          {
            type: 'css/auto',
          },
        ],
      },
    ],
  },
];

export default defineConfig(
  variants.map(({ name, mode, minimize, rules }, idx) =>
    defineConfig({
      name,
      mode,
      devtool: false,
      target: 'web',
      externals: {
        fs: 'node-commonjs fs',
        path: 'node-commonjs path',
      },
      output: {
        filename: `bundle${idx}.js`,
        cssFilename: `bundle${idx}.css`,
      },
      node: {
        __dirname: false,
        __filename: false,
      },
      module: {
        rules,
      },
      optimization: {
        minimize,
        minimizer: minimize
          ? [new rspack.LightningCssMinimizerRspackPlugin()]
          : [],
      },
    }),
  ),
);
