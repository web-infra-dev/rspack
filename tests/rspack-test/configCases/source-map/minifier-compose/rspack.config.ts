import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig(
  [false, true].map((columns) => ({
    devtool: columns ? 'source-map' : 'cheap-module-source-map',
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
                  const original = 'globalThis.second = 2;\n';
                  compilation.emitAsset(
                    filename,
                    new rspack.sources.SourceMapSource(
                      'globalThis.first = 1;\n' + original,
                      filename,
                      {
                        version: 3,
                        sources: ['original.js'],
                        sourcesContent: [original],
                        names: [],
                        mappings: ';AAAA',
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
