import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const baseConfig = defineConfig({
  externals: {
    fs: 'node-commonjs fs',
    path: 'node-commonjs path',
  },
  target: 'web',
  node: {
    __dirname: false,
    __filename: false,
  },
  module: {
    generator: {
      'css/auto': {
        localIdentName: '[name]__[local]',
        exportsOnly: false,
      },
      'css/module': {
        localIdentName: '[name]__[local]',
        exportsOnly: false,
      },
      'css/global': {
        localIdentName: '[name]__[local]',
        exportsOnly: false,
      },
    },
    rules: [
      {
        test: /default\.module\.css$/,
        type: 'css/auto',
      },
      {
        test: /auto\.module\.css$/,
        type: 'css/auto',
        parser: {
          exportGlobals: true,
        },
        generator: {
          exportsConvention: 'camel-case',
        },
      },
      {
        test: /shared\.module\.css$/,
        type: 'css/auto',
        parser: {
          exportGlobals: true,
        },
      },
      {
        test: /plain\.css$/,
        type: 'css/auto',
        parser: {
          exportGlobals: true,
        },
      },
      {
        test: /global\.css$/,
        type: 'css/global',
        parser: {
          exportGlobals: true,
        },
        generator: {
          exportsConvention: 'camel-case',
        },
      },
      {
        test: /pure\.module\.css$/,
        type: 'css/module',
        parser: {
          pure: true,
          exportGlobals: true,
        },
      },
      {
        test: /default-import\.module\.css$/,
        type: 'css/auto',
        parser: {
          exportGlobals: true,
          namedExports: false,
        },
        generator: {
          exportsConvention: 'camel-case',
        },
      },
      {
        test: /camel-only\.module\.css$/,
        type: 'css/module',
        parser: {
          exportGlobals: true,
        },
        generator: {
          exportsConvention: 'camel-case-only',
        },
      },
    ],
  },
});

export default defineConfig([
  {
    ...baseConfig,
    mode: 'development',
    plugins: [
      new rspack.DefinePlugin({
        IS_PROD: false,
      }),
    ],
  },
  {
    ...baseConfig,
    mode: 'production',
    optimization: {
      minimize: true,
      minimizer: [new rspack.LightningCssMinimizerRspackPlugin()],
    },
    plugins: [
      new rspack.DefinePlugin({
        IS_PROD: true,
      }),
    ],
  },
]);
