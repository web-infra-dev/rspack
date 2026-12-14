import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { CssExtractRspackPlugin, type RspackOptions } from '@rspack/core';

const require = createRequire(import.meta.url);
const cssLoader = require.resolve('css-loader');
const lessLoader = require.resolve('less-loader');
const rightLoader = path.join(import.meta.dirname, 'right-loader.mjs');
const countLoader = path.join(import.meta.dirname, 'count-loader.mjs');
const countCssLoader = path.join(import.meta.dirname, 'count-css-loader.mjs');

const clientCssModules = {
  auto: true,
  namedExport: false,
  localIdentName: '[name]__[local]',
};
const serverCssModules = {
  ...clientCssModules,
  exportOnlyLocals: true,
};

export default defineConfig((_env, { testPath }) => {
  const cacheDir = path.join(testPath, 'cache');
  const counterFile = path.join(testPath, 'counts.txt');
  fs.rmSync(cacheDir, { recursive: true, force: true });
  fs.rmSync(counterFile, { force: true });

  const createAliasTarget = (value: string) =>
    `${rightLoader}?${new URLSearchParams({
      value,
      counterFile,
      tag: 'alias',
    }).toString()}`;

  const shared = {
    context: import.meta.dirname,
    devtool: false as const,
    cache: {
      type: 'persistent' as const,
      maxMemoryGenerations: 0,
      storage: { type: 'filesystem' as const, directory: cacheDir },
    },
    snapshot: {
      module: { timestamp: true, hash: true },
    },
    experiments: {
      newCache: {
        codeGeneration: false,
        devtool: false,
        loader: true,
        minimize: false,
        module: false,
        resolver: false,
      },
    },
  };

  const sharedRules = [
    {
      test: /style\.custom$/,
      type: 'javascript/auto',
      use: [
        {
          loader: './query-loader.mjs',
          options: { counterFile },
          cache: {},
        },
      ],
    },
    {
      test: /alias\.custom$/,
      type: 'javascript/auto',
      use: [
        {
          loader: 'aliased-right-loader',
          cache: true,
        },
      ],
    },
    {
      test: /mode\.js$/,
      use: [
        {
          loader: './mode-loader.mjs',
          options: { counterFile },
          cache: { version: 'v1' },
        },
      ],
    },
    {
      test: /non-serializable\.js$/,
      use: [
        {
          loader: './count-loader.mjs',
          options: {
            counterFile,
            tag: 'non-serializable',
            nonSerializable: () => {},
          },
          cache: { version: 'v1' },
        },
      ],
    },
  ];

  const client: RspackOptions = {
    ...shared,
    cache: { ...shared.cache, version: 'client-top' },
    name: 'client',
    target: 'web',
    mode: 'development',
    entry: './client-entry.js',
    output: { filename: 'client.js' },
    resolveLoader: {
      alias: {
        'aliased-right-loader': createAliasTarget('from-alias'),
      },
    },
    module: {
      rules: [
        ...sharedRules,
        {
          test: /inline\.custom$/,
          type: 'javascript/auto',
          use: [
            './pitch-import-loader.mjs',
            {
              loader: rightLoader,
              options: {
                value: 'inline-cached',
                counterFile,
                tag: 'inline',
              },
              cache: true,
              codeFilter: 'marker',
            },
          ],
        },
        {
          test: /filtered-.*\.css$/,
          type: 'javascript/auto',
          use: [
            CssExtractRspackPlugin.loader,
            {
              loader: 'css-loader',
              cache: true,
            },
            {
              loader: countCssLoader,
              options: { counterFile, color: 'crimson' },
              cache: true,
              codeFilter: 'COLOR_HIT',
            },
          ],
        },
        {
          test: /(?:plain|app\.module)\.css$/,
          type: 'javascript/auto',
          use: [
            CssExtractRspackPlugin.loader,
            {
              loader: 'css-loader',
              options: { modules: clientCssModules },
            },
            {
              loader: countLoader,
              options: { counterFile, tag: 'css' },
              cache: true,
            },
          ],
        },
        {
          test: /\.less$/,
          type: 'javascript/auto',
          use: [
            CssExtractRspackPlugin.loader,
            {
              loader: 'css-loader',
              options: { modules: clientCssModules, importLoaders: 1 },
            },
            'builtin:lightningcss-loader',
            {
              loader: 'less-loader',
              cache: true,
            },
          ],
        },
      ],
    },
    plugins: [new CssExtractRspackPlugin({ filename: 'main.css' })],
  };

  const server: RspackOptions = {
    ...shared,
    cache: { ...shared.cache, version: 'server-top' },
    name: 'server',
    dependencies: ['client'],
    target: 'node',
    mode: 'development',
    entry: './index.js',
    output: { filename: 'server.js' },
    resolveLoader: {
      alias: {
        'aliased-right-loader': createAliasTarget('from-alias'),
      },
    },
    module: {
      rules: [
        { test: /\.unused$/, use: [] },
        ...sharedRules,
        {
          test: /inline\.custom$/,
          type: 'javascript/auto',
          use: [
            './pitch-import-loader.mjs',
            {
              loader: './right-loader.mjs',
              options: {
                value: 'inline-cached',
                counterFile,
                tag: 'inline',
              },
              cache: true,
              codeFilter: 'marker',
            },
          ],
        },
        {
          test: /(?:plain|app\.module)\.css$/,
          type: 'javascript/auto',
          use: [
            {
              loader: './ignore-css-loader.mjs',
              options: { modules: serverCssModules },
            },
            {
              loader: cssLoader,
              options: { modules: serverCssModules, importLoaders: 0 },
            },
            {
              loader: './count-loader.mjs',
              options: { counterFile, tag: 'css' },
              cache: true,
            },
          ],
        },
        {
          test: /\.less$/,
          type: 'javascript/auto',
          use: [
            {
              loader: './ignore-css-loader.mjs',
              options: { modules: serverCssModules },
            },
            {
              loader: cssLoader,
              options: { modules: serverCssModules, importLoaders: 0 },
            },
            {
              loader: lessLoader,
              cache: true,
            },
          ],
        },
      ],
    },
  };

  const extractReuse: RspackOptions = {
    ...shared,
    name: 'extract-reuse',
    dependencies: ['server'],
    target: 'web',
    mode: 'development',
    entry: './filtered-entry.js',
    output: { filename: 'extract-reuse.js' },
    module: {
      rules: [
        { test: /\.unused$/, use: [] },
        {
          test: /filtered-.*\.css$/,
          type: 'javascript/auto',
          use: [
            CssExtractRspackPlugin.loader,
            {
              loader: 'css-loader',
              cache: true,
            },
            {
              loader: countCssLoader,
              options: { counterFile, color: 'crimson' },
              cache: true,
              codeFilter: 'COLOR_HIT',
            },
          ],
        },
      ],
    },
    plugins: [new CssExtractRspackPlugin({ filename: 'extract-reuse.css' })],
  };

  const invalidate: RspackOptions = {
    ...shared,
    name: 'invalidate',
    dependencies: ['extract-reuse'],
    target: 'node',
    mode: 'production',
    entry: './invalidate-entry.js',
    output: { filename: 'invalidate.js' },
    resolveLoader: {
      alias: {
        'aliased-right-loader': createAliasTarget('from-alias-v2'),
      },
    },
    module: {
      rules: [
        { test: /\.unused$/, use: [] },
        {
          test: /mode\.js$/,
          use: [
            {
              loader: './mode-loader.mjs',
              options: { counterFile },
              cache: { version: 'v2' },
            },
          ],
        },
        {
          test: /alias\.custom$/,
          type: 'javascript/auto',
          use: [
            {
              loader: 'aliased-right-loader',
              cache: true,
            },
          ],
        },
        {
          test: /filtered-.*\.css$/,
          type: 'javascript/auto',
          use: [
            {
              loader: cssLoader,
              cache: true,
            },
            {
              loader: './count-css-loader.mjs',
              options: { counterFile, color: 'crimson' },
              cache: true,
              codeFilter: 'COLOR_HIT',
            },
          ],
        },
      ],
    },
  };

  return [client, server, extractReuse, invalidate];
});
