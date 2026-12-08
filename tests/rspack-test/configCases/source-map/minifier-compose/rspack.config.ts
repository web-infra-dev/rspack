import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const first = 'globalThis.text = "😀"; globalThis.first = 1;';
const second = 'globalThis.second = 2;';
const original = [first, second].join('\n');

export default defineConfig(
  (['source-map', 'cheap-module-source-map'] as const).map((devtool) => {
    const filename = `minifier-input-${devtool}.js`;
    const input = new rspack.sources.SourceMapSource(
      ['unmapped();', first, 'gap();', second].join('\n'),
      filename,
      {
        version: 3,
        sources: ['unused.js', 'original.js', 'original.js'],
        sourcesContent: ['', original, original],
        ignoreList: [2],
        names: [],
        // Input lines 2 and 4 use different IDs for the same source.
        mappings: ';ACAA;;ACCA',
      },
    );
    return {
      devtool,
      externals: ['source-map'],
      externalsType: 'commonjs',
      optimization: {
        minimize: true,
        minimizer: [
          new rspack.SwcJsMinimizerRspackPlugin({
            minimizerOptions: { compress: false, mangle: false },
          }),
        ],
      },
      plugins: [
        new rspack.DefinePlugin({ MINIFIED_ASSET: JSON.stringify(filename) }),
        definePlugin((compiler) => {
          compiler.hooks.thisCompilation.tap(
            'MinifierCompose',
            (compilation) => {
              compilation.hooks.processAssets.tap(
                {
                  name: 'MinifierCompose',
                  stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
                },
                () => compilation.emitAsset(filename, input),
              );
            },
          );
        }),
      ],
    };
  }),
);
