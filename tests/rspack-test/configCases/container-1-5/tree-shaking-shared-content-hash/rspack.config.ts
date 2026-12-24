import { defineConfig } from '@rspack/cli';
import { container, DefinePlugin } from '@rspack/core';

const { ModuleFederationPlugin } = container;

export default defineConfig(
  [true, false].map((realContentHash) => {
    const name = `real_content_hash_${realContentHash}`;
    return {
      entry: './index.js',
      output: {
        publicPath: 'PUBLIC_PATH',
        chunkFilename: `${name}-[id].js`,
      },
      target: 'async-node',
      optimization: {
        realContentHash,
      },
      plugins: [
        new DefinePlugin({ CASE_NAME: JSON.stringify(name) }),
        new ModuleFederationPlugin({
          name,
          library: { type: 'commonjs-module' },
          manifest: { fileName: `${name}.json` },
          treeShakingSharedDir: `independent-${name}`,
          shared: {
            'ui-lib': {
              requiredVersion: '*',
              treeShaking: {
                mode: 'runtime-infer',
                filename: 'shared.[contenthash].js',
              },
            },
          },
        }),
      ],
    };
  }),
);
