import { defineConfig, definePlugin } from '@rspack/cli';
import { CssExtractRspackPlugin } from '@rspack/core';

const config = (i: number) =>
  defineConfig({
    externals: {
      fs: 'node-commonjs fs',
      path: 'node-commonjs path',
    },
    entry: {
      a: './a',
      b: './b',
      c: './c.css',
      x: './x', // also imports chunk but with different exports
    },
    output: {
      filename: `${i}_[name].js`,
    },
    module: {
      rules: [
        {
          oneOf: [
            {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [CssExtractRspackPlugin.loader, 'css-loader'],
            },
            { test: /\.js$/ },
            { type: 'asset' },
          ],
        },
      ],
    },
    optimization: {
      chunkIds: 'named',
      // Keep each async import's styles in a single file for the loader tests.
      splitChunks: { minSize: 20000 },
    },
    target: 'web',
    node: {
      __dirname: false,
    },
    plugins: [
      new CssExtractRspackPlugin(),
      definePlugin((compiler) => {
        compiler.hooks.done.tap('Test', (stats) => {
          const chunkIds = stats
            .toJson({ all: false, chunks: true, ids: true })
            .chunks?.map((c) => c.id)
            .sort();

          expect(chunkIds).toEqual(
            process.env.WASM
              ? [
                  'a',
                  'b',
                  'c',
                  'chunk_js-_bcb50',
                  'chunk_js-_bcb51',
                  'chunk_js-_bcb52',
                  'd_css',
                  'x',
                ]
              : [
                  'a',
                  'b',
                  'c',
                  'chunk_js-_aaff0',
                  'chunk_js-_aaff1',
                  'chunk_js-_aaff2',
                  'd_css',
                  'x',
                ],
          );
        });
      }),
    ],
  });

export default [config(0), config(1)];
