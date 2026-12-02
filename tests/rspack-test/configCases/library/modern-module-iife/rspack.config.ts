import { defineConfig } from '@rspack/cli';

export default [
  ...[false, true].map((minimize) =>
    defineConfig({
      entry: {
        main: './widget.js',
        commonjs: './commonjs.cjs',
        dynamic: './dynamic.js',
      },
      output: {
        library: { type: 'modern-module' },
        iife: true,
        asyncChunks: false,
        filename: `${minimize ? 'minified' : 'unminified'}/[name].mjs`,
      },
      optimization: { minimize, runtimeChunk: false, splitChunks: false },
    }),
  ),
  defineConfig({
    entry: {
      main: './index.js',
      widget: { import: './widget.js', filename: 'widget.mjs' },
    },
    output: { module: true, library: { type: 'modern-module' }, iife: false },
    optimization: { runtimeChunk: false },
  }),
];
