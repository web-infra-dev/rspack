import { defineConfig } from '@rspack/cli';
import { container, NormalModuleReplacementPlugin } from '@rspack/core';
import { resolve } from 'node:path';

const { ModuleFederationPlugin } = container;

export default defineConfig({
  entry: './index.js',
  output: {
    publicPath: 'PUBLIC_PATH',
    chunkFilename: '[id].js',
  },
  target: 'async-node',
  plugins: [
    new NormalModuleReplacementPlugin(
      /[\\/]\.rspack-mf-runtime[\\/]/,
      ({ createData }) => {
        if (createData) {
          createData.context = resolve(import.meta.dirname, 'plugins');
        }
      },
    ),
    new ModuleFederationPlugin({
      name: 'tree_shaking_shared_pnpm_versions',
      filename: 'remoteEntry.js',
      library: {
        type: 'commonjs-module',
        name: 'tree_shaking_shared_pnpm_versions',
      },
      runtimePlugins: ['./runtime-plugin.js'],
      shared: {
        'ui-lib': {
          requiredVersion: '*',
          treeShaking: {
            mode: 'runtime-infer',
          },
        },
      },
    }),
  ],
});
