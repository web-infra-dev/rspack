import assert from 'node:assert/strict';
import { defineConfig } from '@rspack/cli';
import { Compilation, type Compiler, container } from '@rspack/core';

const federationRuntimePattern = /\.federation\.instance\s*=/;

export default defineConfig({
  mode: 'development',
  devtool: false,
  entry: {
    local: './local.js',
    remote: './remote.js',
  },
  output: {
    filename: '[name].js',
    chunkFilename: '[name].js',
  },
  plugins: [
    new container.ModuleFederationPlugin({
      name: 'hmr_remove_unused_runtime_remote',
      removeUnusedRuntime: true,
      remotes: {
        remote:
          "promise Promise.resolve({ get: () => Promise.resolve(() => 'remote-value'), init: () => {} })",
      },
    }),
    {
      apply(compiler: Compiler) {
        compiler.hooks.thisCompilation.tap('CheckHmrRemote', (compilation) => {
          compilation.hooks.processAssets.tap(
            {
              name: 'CheckHmrRemote',
              stage: Compilation.PROCESS_ASSETS_STAGE_REPORT,
            },
            () => {
              const localAsset = compilation.getAsset('local.js');
              if (localAsset) {
                assert.doesNotMatch(
                  String(localAsset.source.source()),
                  federationRuntimePattern,
                  'local.js should omit federation runtime across HMR updates',
                );
              }
              const remoteAsset = compilation.getAsset('remote.js');
              if (remoteAsset) {
                assert.match(
                  String(remoteAsset.source.source()),
                  federationRuntimePattern,
                  'remote.js should retain federation runtime across HMR updates',
                );
              }
            },
          );
        });
      },
    },
  ],
});
