import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [true, false].map((asyncChunks) => ({
    target: [`async-node${process.versions.node.split('.').map(Number)[0]}`],
    mode: 'none',
    output: {
      asyncChunks,
    },
    experiments: {
      deferImport: true,
    },
    optimization: {
      moduleIds: 'named',
      chunkIds: 'named',
    },
  })),
);
