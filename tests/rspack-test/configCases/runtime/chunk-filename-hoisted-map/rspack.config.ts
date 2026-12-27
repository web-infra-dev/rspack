import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig(
  ['[id].[contenthash].js', '[name].[chunkhash].js'].flatMap((chunkFilename) =>
    [false, true].flatMap((arrowFunction) =>
      [false, true].map((staticUrl) => ({
        target: 'node',
        output: {
          chunkFilename,
          environment: { arrowFunction },
        },
        optimization: {
          chunkIds: 'natural',
          ...(staticUrl && {
            splitChunks: {
              cacheGroups: {
                c: {
                  test: /[\\/]c\.js$/,
                  chunks: 'async',
                  enforce: true,
                  filename: 'static-[contenthash].js',
                },
              },
            },
          }),
        },
        plugins: [new rspack.DefinePlugin({ STATIC_URL: staticUrl })],
      })),
    ),
  ),
);
