import { defineConfig, definePlugin } from '@rspack/cli';
import {
  rspack,
  type RspackOptions,
  type SwcJsMinimizerRspackPluginOptions,
} from '@rspack/core';

type Fixture = {
  target: 'es5' | 'es2020';
  sourceMap?: boolean;
  replaceAsset?: boolean;
  publicPath?: string;
  format?: NonNullable<
    SwcJsMinimizerRspackPluginOptions['minimizerOptions']
  >['format'];
  wholeAsset?: boolean;
};

const cases: Fixture[] = [
  { target: 'es5', format: {} },
  { target: 'es2020', sourceMap: true, format: { asciiOnly: true } },
  { target: 'es2020', replaceAsset: true, wholeAsset: true },
  {
    target: 'es2020',
    publicPath: '/静态/',
    format: { asciiOnly: true },
    wholeAsset: true,
  },
  { target: 'es2020', publicPath: '/静态/', format: { asciiOnly: false } },
  { target: 'es2020', format: { ascii_only: true } },
  { target: 'es2020', format: { comments: false }, wholeAsset: true },
];

export default defineConfig(
  cases.map((fixture, index): RspackOptions => {
    const {
      target,
      sourceMap = false,
      replaceAsset = false,
      publicPath = '/',
      format,
      wholeAsset = false,
    } = fixture;
    const filename = `bundle${index}.js`;
    return {
      mode: 'production',
      target: ['node', target],
      devtool: sourceMap ? 'source-map' : false,
      output: { filename, publicPath },
      node: { __dirname: false },
      externals: { 'source-map': 'commonjs source-map' },
      optimization: {
        concatenateModules: false,
        minimize: true,
        minimizer: [
          new rspack.SwcJsMinimizerRspackPlugin({
            minifyBeforeChunking: true,
            minimizerOptions: { format },
          }),
        ],
      },
      plugins: [
        new rspack.DefinePlugin({
          BUNDLE_FILENAME: JSON.stringify(filename),
          SOURCE_MAP: JSON.stringify(sourceMap),
          EXPECT_WHOLE_ASSET: JSON.stringify(wholeAsset),
          ASCII_ONLY: JSON.stringify(
            format?.asciiOnly ?? format?.ascii_only ?? false,
          ),
          EXPECTED_PUBLIC_PATH: JSON.stringify(publicPath),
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
