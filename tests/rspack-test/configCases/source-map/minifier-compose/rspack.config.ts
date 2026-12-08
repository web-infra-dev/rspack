import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig(
  [false, true].map((columns) => ({
    devtool: columns ? 'source-map' : 'cheap-module-source-map',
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
      new rspack.DefinePlugin({ HAS_COLUMN_MAP: JSON.stringify(columns) }),
      {
        apply(compiler) {
          compiler.hooks.thisCompilation.tap(
            'MinifierCompose',
            (compilation) => {
              compilation.hooks.processAssets.tap(
                {
                  name: 'MinifierCompose',
                  stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
                },
                () => {
                  const filename = columns
                    ? 'minifier-input-columns.js'
                    : 'minifier-input-lines.js';
                  const first = 'globalThis.text = "😀"; globalThis.first = 1;';
                  const second = 'globalThis.second = 2;';
                  const original = first + '\n' + second;
                  compilation.emitAsset(
                    filename,
                    new rspack.sources.SourceMapSource(
                      'unmapped();\n' + first + '\ngap();\n' + second,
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
                    ),
                  );
                },
              );
            },
          );
        },
      },
    ],
  })),
);
