import { defineConfig } from '@rspack/cli';

export default defineConfig(
  ['[id].[contenthash].js', '[name].[chunkhash].js'].flatMap((chunkFilename) =>
    [false, true].map((arrowFunction) => ({
      target: 'node',
      output: {
        chunkFilename,
        environment: { arrowFunction },
      },
      optimization: { chunkIds: 'natural' },
    })),
  ),
);
