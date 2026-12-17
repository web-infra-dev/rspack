import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [
  ...[false, true].map((minimize) =>
    defineConfig({
      target: 'es2020',
      entry: {
        main: './widget.js',
        commonjs: './commonjs.cjs',
        dynamic: './dynamic.js',
        external: './external.js',
        meta: './meta.js',
      },
      output: {
        library: { type: 'modern-module' },
        enabledLibraryTypes: ['modern-module'],
        iife: true,
        filename: `${minimize ? 'minified' : 'unminified'}/[name].mjs`,
      },
      module: {
        rules: [
          { test: /meta-dep\.js$/, parser: { importMeta: 'preserve-unknown' } },
        ],
      },
      externals: {
        external: 'module node:path',
        shared: 'global node:fs',
        lazy: 'var node:util',
      },
      plugins: [new DefinePlugin({ 'import.meta.env.MODE': '"test"' })],
      optimization: { minimize, runtimeChunk: false, splitChunks: false },
    }),
  ),
  defineConfig({
    entry: {
      main: './index.js',
      widget: { import: './widget.js', filename: 'widget.mjs' },
    },
    output: { library: { type: 'modern-module' }, iife: false },
    optimization: { runtimeChunk: false },
  }),
];
