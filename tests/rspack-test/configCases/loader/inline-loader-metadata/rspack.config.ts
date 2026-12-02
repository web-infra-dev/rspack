import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { CssExtractRspackPlugin } from '@rspack/core';

export default defineConfig({
  context: import.meta.dirname,
  resolveLoader: {
    alias: {
      'aliased-transform-loader': `${path.join(import.meta.dirname, 'transform-loader.mjs')}?value=from-alias`,
    },
  },
  module: {
    rules: [
      {
        test: /\.never-match$/,
        use: [
          {
            loader: './transform-loader.mjs',
            ident: 'string-filter',
            options: { value: 'string-hit' },
            codeFilter: 'MARKER_STR',
            parallel: true,
          },
          {
            loader: './transform-loader.mjs',
            ident: 'regexp-filter',
            options: { value: 'regexp-hit' },
            codeFilter: /MARKER_REGEXP/,
            parallel: true,
          },
          {
            loader: 'aliased-transform-loader',
            ident: 'alias-meta-only',
            codeFilter: 'MARKER_ALIAS',
          },
          {
            loader: 'builtin:swc-loader',
            ident: 'shared-swc',
            options: {
              jsc: {
                parser: {
                  syntax: 'typescript',
                },
              },
            },
          },
          {
            loader: './transform-loader.mjs',
            ident: 'shared-js',
            options: { value: 'shared-js-hit' },
            codeFilter: 'MARKER_SHARED_JS',
            parallel: true,
          },
          {
            loader: './transform-loader.mjs',
            ident: 'static-redef-target',
            options: { value: 'static-redef' },
            codeFilter: 'MARKER_STATIC_REDEF',
            parallel: true,
          },
        ],
      },
      {
        test: /\.never-match-consumer$/,
        use: [
          'builtin:swc-loader??shared-swc',
          './transform-loader.mjs??shared-js',
        ],
      },
      {
        test: /\.rule-shared-js\.js$/,
        use: ['./transform-loader.mjs??shared-js'],
      },
      {
        test: /\.rule-shared-override\.js$/,
        use: [
          {
            loader: './transform-loader.mjs??shared-js',
            codeFilter: 'MARKER_RULE_OVERRIDE',
          },
        ],
      },
      {
        test: /\.rule-shared-swc\.ts$/,
        use: ['builtin:swc-loader??shared-swc'],
      },
      {
        test: /\.func-consumer-js\.js$/,
        use: () => ['./transform-loader.mjs??shared-js'],
      },
      {
        test: /\.func-consumer-swc\.ts$/,
        use: () => ['builtin:swc-loader??shared-swc'],
      },
      {
        test: /\.func-redef\.js$/,
        use: () => [
          {
            loader: './transform-loader.mjs',
            ident: 'static-redef-target',
            options: { value: 'func-redef' },
          },
        ],
      },
      {
        test: /\.alias-filter\.js$/,
        use: [
          {
            loader: 'aliased-transform-loader',
            codeFilter: 'MARKER_ALIAS',
          },
        ],
      },
      {
        test: /\.alias-cache\.js$/,
        use: [
          {
            loader: 'aliased-transform-loader',
            cache: true,
          },
        ],
      },
      {
        test: /\.alias-override\.js$/,
        use: [
          {
            loader: 'aliased-transform-loader',
            options: { value: 'from-options' },
            codeFilter: 'MARKER_ALIAS',
          },
        ],
      },
      {
        test: /\.virtual\.js$/,
        use: [
          './pitch-import-loader.mjs',
          {
            loader: './transform-loader.mjs',
            options: { value: 'pitched-hit' },
            codeFilter: 'MARKER_PITCH',
            parallel: true,
          },
        ],
      },
      {
        test: /\.func-shared\.js$/,
        use: ({ issuer }) => {
          if (issuer.endsWith('func-issuer-options.js')) {
            return [
              {
                loader: './transform-loader.mjs',
                options: { value: 'from-func-options' },
                codeFilter: 'MARKER_FUNC',
              },
            ];
          }
          return [
            {
              loader: './transform-loader.mjs',
              codeFilter: 'MARKER_FUNC',
            },
          ];
        },
      },
      {
        test: /\.func-pitch\.js$/,
        use: () => [
          './pitch-import-loader.mjs',
          {
            loader: './transform-loader.mjs',
            options: { value: 'func-pitched-path' },
            parallel: true,
          },
        ],
      },
      {
        test: /\.func-pitch-ident\.js$/,
        use: ({ resource }) =>
          resource?.endsWith('sync.func-pitch-ident.js')
            ? [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'func-pitched-sync',
                  options: { value: 'func-pitched-sync' },
                },
              ]
            : [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'func-pitched-explicit',
                  options: { value: 'func-pitched-explicit' },
                  parallel: { maxWorkers: 1 },
                },
              ],
      },
      {
        test: /\.extract-js\.css$/,
        type: 'javascript/auto',
        use: [
          CssExtractRspackPlugin.loader,
          'css-loader',
          {
            loader: './css-transform-loader.mjs',
            options: { color: 'crimson' },
            codeFilter: 'CSS_FILTER_MARKER',
            parallel: true,
          },
        ],
      },
      {
        test: /\.extract-builtin\.css$/,
        type: 'javascript/auto',
        use: [
          CssExtractRspackPlugin.loader,
          'css-loader',
          {
            loader: 'builtin:lightningcss-loader',
            options: {
              targets: { edge: '12' },
              include: { nesting: true },
            },
            codeFilter: 'BUILTIN_NESTING_MARKER',
          },
        ],
      },
    ],
  },
  plugins: [new CssExtractRspackPlugin({ filename: 'extracted.css' })],
});
