import { defineConfig, definePlugin } from '@rspack/cli';
import { Compilation, sources } from '@rspack/core';

const stage = Compilation.PROCESS_ASSETS_STAGE_DEV_TOOLING;

export default defineConfig({
  devtool: 'source-map',
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        let original: sources.Source;
        const { processAssets } = compilation.hooks;
        processAssets.tap({ name: 'Before', stage: stage - 1 }, (assets) => {
          // DevTool sees the same source on both builds.
          original = assets['bundle.js'];
          compilation.updateAsset(
            'bundle.js',
            new sources.OriginalSource('/* fixed */', 'fixed.js'),
          );
        });
        processAssets.tap({ name: 'After', stage: stage + 1 }, (assets) => {
          compilation.updateAsset(
            'bundle.js',
            (source) => new sources.ConcatSource(original, '\n', source),
          );
          const map = JSON.parse(assets['bundle.js.map'].source().toString());
          map.sourceRoot = compilation.hash;
          compilation.updateAsset(
            'bundle.js.map',
            new sources.RawSource(JSON.stringify(map)),
          );
        });
      });
    }),
  ],
});
