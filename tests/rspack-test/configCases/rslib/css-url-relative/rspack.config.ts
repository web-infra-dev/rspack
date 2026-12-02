import { defineConfig } from '@rspack/cli';
import { rspack, type Configuration } from '@rspack/core';

const assetRules = [
  {
    test: /\.svg$/i,
    oneOf: [
      {
        resourceQuery: /fixed/,
        type: 'asset/resource',
        generator: {
          filename: 'images/[name][ext]',
          publicPath: 'https://cdn.example.com/',
        },
      },
      {
        resourceQuery: /auto/,
        type: 'asset/resource',
        generator: {
          filename: 'images/[name][ext]',
          publicPath: 'auto',
        },
      },
      {
        resourceQuery: /inline/,
        type: 'asset/inline',
      },
      {
        type: 'asset/resource',
        generator: {
          filename: 'images/[name][ext]',
        },
      },
    ],
  },
];

function createConfig({
  name,
  filename,
  cssFilename,
  publicPath,
}: {
  name: string;
  filename: string;
  cssFilename: string;
  publicPath: string;
}): Configuration {
  return {
    name,
    devtool: false,
    target: 'web',
    mode: 'development',
    entry: './index.js',
    output: {
      filename,
      cssFilename,
      publicPath,
      module: true,
      library: {
        type: 'module',
      },
    },
    module: {
      generator: {
        'css/auto': {
          exportsOnly: false,
        },
      },
      rules: [
        ...assetRules,
        {
          test: /\.css$/,
          oneOf: [
            {
              resourceQuery: /^\?text$/,
              type: 'css/auto',
              parser: { exportType: 'text' },
            },
            {
              type: 'css/auto',
            },
          ],
        },
      ],
    },
    plugins: [new rspack.experiments.RslibPlugin()],
  };
}

export default defineConfig([
  createConfig({
    name: 'root-auto-public-path',
    filename: 'root.mjs',
    cssFilename: 'root.css',
    publicPath: 'auto',
  }),
  createConfig({
    name: 'nested-auto-public-path',
    filename: 'nested.mjs',
    cssFilename: 'css/nested.css',
    publicPath: 'auto',
  }),
  createConfig({
    name: 'explicit-public-path',
    filename: 'explicit.mjs',
    cssFilename: 'explicit.css',
    publicPath: '/',
  }),
]);
