import { defineConfig, definePlugin } from '@rspack/cli';
import { type Configuration, CssExtractRspackPlugin } from '@rspack/core';

function createConfig(
  name: string,
  {
    explicitMinSize,
    extract,
  }: { explicitMinSize?: number; extract?: boolean } = {},
): Configuration {
  return defineConfig({
    name,
    mode: 'production',
    target: 'node',
    entry: './index.js',
    output: {
      filename: `${name}-[name].js`,
      chunkFilename: `${name}-[id].js`,
      cssFilename: `${name}-[name].css`,
      cssChunkFilename: `${name}-[id].css`,
    },
    experiments: {
      css: !extract,
    },
    module: {
      ...(extract
        ? {}
        : {
            generator: {
              'css/auto': {
                exportsOnly: false,
              },
            },
          }),
      rules: [
        extract
          ? {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [CssExtractRspackPlugin.loader, 'css-loader'],
            }
          : {
              test: /\.css$/,
              type: 'css/auto',
            },
        {
          test: /\.svg$/,
          type: 'asset/resource',
        },
      ],
    },
    optimization: {
      minimize: false,
      chunkIds: 'named',
      ...(explicitMinSize !== undefined
        ? { splitChunks: { minSize: explicitMinSize } }
        : {}),
    },
    plugins: [
      ...(extract
        ? [
            new CssExtractRspackPlugin({
              filename: `${name}-[name].css`,
              chunkFilename: `${name}-[id].css`,
            }),
          ]
        : []),
      definePlugin((compiler) => {
        compiler.hooks.afterEnvironment.tap(
          'AssertDefaultMinSizeNumber',
          () => {
            expect(
              compiler.options.optimization.splitChunks &&
                compiler.options.optimization.splitChunks.minSize,
            ).toBe(20000);
          },
        );
        compiler.hooks.done.tap('AssertCssChunks', (stats) => {
          expect(stats.compilation.errors.map((e) => e.message)).toEqual([]);
          const assets = stats.compilation.getAssets().map((a) => a.name);
          const cssAssets = assets.filter((a) => a.endsWith('.css'));
          const jsAssets = assets.filter((a) => a.endsWith('.js'));

          if (explicitMinSize === undefined) {
            // Default minSize: small shared CSS / CSS Modules are deduplicated into 1 shared CSS chunk
            expect(cssAssets.length).toBe(1);
            if (extract) {
              // ExtractCssModule has no JS source type, so only main + 2 route JS chunks exist
              expect(jsAssets.length).toBe(3);
            } else {
              // Native CSS Modules emit 1 shared chunk (CSS + CSS Module JS exports),
              // while shared-small.js and shared.svg (< 20KB JS) are NOT split into extra JS chunks
              expect(jsAssets.length).toBe(4);
            }
          } else {
            // Explicit numeric minSize applies to both CSS and JS: small CSS stays duplicated in both route chunks
            expect(cssAssets.length).toBe(2);
            expect(jsAssets.length).toBe(3);
          }
        });
      }),
    ],
  });
}

export default [
  createConfig('native-default'),
  createConfig('native-explicit', { explicitMinSize: 20000 }),
  createConfig('extract-default', { extract: true }),
  createConfig('extract-explicit', { extract: true, explicitMinSize: 20000 }),
];
