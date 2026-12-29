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
        const compress = (version: string, stage: number) => {
          compilation.hooks.processAssets.tap(
            { name: 'CompressFallbackPlugin', stage },
            (assets) => {
              const name = `${version}/share-entry.js`;
              const source = assets[name];
              if (!source) return;
              compilation.emitAsset(
                `${name}.gz`,
                new sources.RawSource(gzipSync(source.buffer())),
              );
              compilation.deleteAsset(name);
            },
          );
        };

        // Remove one version before hashing and the other after hashing.
        compress('1.0.0', Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE);
        compress('2.0.0', Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER);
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
