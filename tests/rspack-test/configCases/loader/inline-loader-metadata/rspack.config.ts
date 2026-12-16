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
            ident: 'shared-js',
            options: { value: 'shared-js-hit' },
            codeFilter: 'MARKER_A',
            parallel: true,
          },
          {
            loader: './transform-loader.mjs',
            ident: 'regexp-filter',
            options: { value: 'regexp-hit' },
            codeFilter: /MARKER_A/,
            parallel: true,
          },
          {
            loader: 'aliased-transform-loader',
            ident: 'alias-meta-only',
            codeFilter: 'MARKER_A',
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
            ident: 'static-redef-clear',
            options: { value: 'static-redef-clear' },
            codeFilter: 'MARKER_A',
            parallel: true,
          },
          {
            loader: './transform-loader.mjs',
            ident: 'static-redef-override',
            options: { value: 'static-redef-override' },
            codeFilter: 'MARKER_A',
            parallel: true,
          },
        ],
      },
      {
        resourceQuery: /^\?rule-shared-js$/,
        use: ['./transform-loader.mjs??shared-js'],
      },
      {
        resourceQuery: /^\?rule-shared-override$/,
        use: [
          {
            loader: './transform-loader.mjs??shared-js',
            codeFilter: 'MARKER_B',
          },
        ],
      },
      {
        resourceQuery: /^\?rule-shared-swc$/,
        use: ['builtin:swc-loader??shared-swc'],
      },
      {
        resourceQuery: /^\?alias-filter$/,
        use: [
          {
            loader: 'aliased-transform-loader',
            codeFilter: 'MARKER_A',
          },
        ],
      },
      {
        resourceQuery: /^\?alias-override$/,
        use: [
          {
            loader: 'aliased-transform-loader',
            options: { value: 'from-options' },
            codeFilter: 'MARKER_A',
          },
        ],
      },
      {
        resourceQuery: /^\?pitch$/,
        use: [
          './pitch-import-loader.mjs',
          {
            loader: './transform-loader.mjs',
            options: { value: 'pitched-hit' },
            codeFilter: 'MARKER_A',
            parallel: true,
          },
        ],
      },
      {
        resourceQuery: /^\?func-shared=/,
        use: ({ resourceQuery }) => [
          resourceQuery === '?func-shared=options'
            ? {
                loader: './transform-loader.mjs',
                options: { value: 'from-func-options' },
                codeFilter: 'MARKER_A',
              }
            : {
                loader: './transform-loader.mjs',
                codeFilter: 'MARKER_A',
              },
        ],
      },
      {
        resourceQuery: /^\?func-pitch$/,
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
        resourceQuery: /^\?func-(consumer|pitch-|redef)/,
        use: ({ resourceQuery }) => {
          switch (resourceQuery) {
            case '?func-consumer-js':
              return ['./transform-loader.mjs??shared-js'];
            case '?func-consumer-swc':
              return ['builtin:swc-loader??shared-swc'];
            case '?func-pitch-parallel':
              return [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'func-pitched-explicit',
                  options: { value: 'func-pitched-explicit' },
                  parallel: { maxWorkers: 1 },
                },
              ];
            case '?func-pitch-sync':
              return [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'func-pitched-sync',
                  options: { value: 'func-pitched-sync' },
                },
              ];
            case '?func-redef':
              return [
                {
                  loader: './transform-loader.mjs',
                  ident: 'static-redef-clear',
                  options: { value: 'func-redef-clear' },
                },
              ];
            case '?func-redef-pitch-clear':
              return [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'static-redef-clear',
                  options: { value: 'func-redef-clear' },
                },
              ];
            case '?func-redef-pitch-override':
              return [
                './pitch-import-loader.mjs',
                {
                  loader: './transform-loader.mjs',
                  ident: 'static-redef-override',
                  options: { value: 'func-redef-override' },
                  codeFilter: 'MARKER_B',
                },
              ];
            default:
              return [];
          }
        },
      },
      {
        resourceQuery: /^\?dup-ident-unfiltered$/,
        use: [
          {
            loader: './transform-loader.mjs',
            ident: 'dup-static-ident',
            options: { value: 'dup-earlier' },
          },
        ],
      },
      {
        resourceQuery: /^\?dup-ident-filtered$/,
        use: [
          {
            loader: './transform-loader.mjs',
            ident: 'dup-static-ident',
            options: { value: 'dup-later' },
            codeFilter: 'MARKER_A',
            parallel: true,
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
