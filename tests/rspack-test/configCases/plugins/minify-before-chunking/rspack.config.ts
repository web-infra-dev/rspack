import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack, type RspackOptions } from '@rspack/core';

const cases = [
  { target: 'es5', sourceMap: false, replaceAsset: false },
  { target: 'es2020', sourceMap: true, replaceAsset: false },
  { target: 'es2020', sourceMap: false, replaceAsset: true },
] as const;

export default defineConfig(
  cases.map(({ target, sourceMap, replaceAsset }, index): RspackOptions => {
    const filename = `bundle${index}.js`;
    return {
      mode: 'production',
      target: ['node', target],
      devtool: sourceMap ? 'source-map' : false,
      output: { filename },
      node: { __dirname: false },
      externals: { 'source-map': 'commonjs source-map' },
      optimization: {
        concatenateModules: false,
        minimize: true,
        minimizer: [
          new rspack.SwcJsMinimizerRspackPlugin({
            minifyBeforeChunking: true,
          }),
        ],
      },
      plugins: [
        new rspack.DefinePlugin({
          BUNDLE_FILENAME: JSON.stringify(filename),
          SOURCE_MAP: JSON.stringify(sourceMap),
          ASSET_REPLACED: JSON.stringify(replaceAsset),
        }),
        ...(replaceAsset
          ? [
              definePlugin((compiler) => {
                const name = 'ReplaceBundle';
                compiler.hooks.compilation.tap(name, (compilation) => {
                  compilation.hooks.processAssets.tap(
                    {
                      name,
                      stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
                    },
                    () => {
                      compilation.updateAsset(
                        filename,
                        (asset) =>
                          new rspack.sources.RawSource(
                            `${asset.source()};globalThis.__replacementRan = true;`,
                          ),
                      );
                    },
                  );
                });
              }),
            ]
          : []),
      ],
    };
  }),
);
