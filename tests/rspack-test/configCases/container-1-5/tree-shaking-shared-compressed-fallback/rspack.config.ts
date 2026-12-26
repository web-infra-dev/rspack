import { gzipSync } from 'node:zlib';
import { defineConfig } from '@rspack/cli';
import { type Compiler, container } from '@rspack/core';

const { ModuleFederationPlugin } = container;

// Like compression-webpack-plugin with `deleteOriginalAssets`.
class CompressFallbackPlugin {
  apply(compiler: Compiler) {
    const { Compilation, sources } = compiler.rspack;
    compiler.hooks.thisCompilation.tap(
      'CompressFallbackPlugin',
      (compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'CompressFallbackPlugin',
            stage: Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER,
          },
          (assets) => {
            for (const name of Object.keys(assets)) {
              if (!name.endsWith('share-entry.js')) continue;
              compilation.emitAsset(
                `${name}.gz`,
                new sources.RawSource(gzipSync(assets[name].buffer())),
              );
              compilation.deleteAsset(name);
            }
          },
        );
      },
    );
  }
}

export default defineConfig({
  entry: './index.js',
  target: 'async-node',
  optimization: {
    realContentHash: true,
  },
  plugins: [
    // The fallback compilers apply this plugin before the one which reads the emitted filename.
    new CompressFallbackPlugin(),
    new ModuleFederationPlugin({
      name: 'compressed_fallback',
      library: { type: 'commonjs-module' },
      treeShakingSharedDir: 'independent-compressed',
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
