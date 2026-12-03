import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig([
  {
    name: 'default-split',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'default-split/[name].js',
      chunkFilename: 'default-split/[name].js',
      cssFilename: 'default-split/[name].css',
      cssChunkFilename: 'default-split/[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    optimization: {
      splitChunks: {
        chunks: 'async',
        minSize: 500,
        minChunks: 2,
        cacheGroups: {
          default: {
            minChunks: 2,
            reuseExistingChunk: true,
          },
        },
      },
    },
    plugins: [
      new rspack.experiments.CssCompatPlugin(),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_DEFAULT_SPLIT', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(0);
            const assetNames = stats.compilation.getAssets().map((a) => a.name);
            const jsAssets = assetNames
              .filter((name) => name.endsWith('.js'))
              .sort();
            const cssAssets = assetNames
              .filter((name) => name.endsWith('.css'))
              .sort();

            expect(jsAssets).toEqual([
              'default-split/main.js',
              'default-split/page1.js',
              'default-split/page2.js',
            ]);

            const sharedCssAssets = cssAssets.filter(
              (name) =>
                name !== 'default-split/page1.css' &&
                name !== 'default-split/page2.css',
            );
            expect(sharedCssAssets).toHaveLength(1);
            const sharedCss = stats.compilation
              .getAsset(sharedCssAssets[0])!
              .source.source()
              .toString();
            expect(sharedCss).toContain('sharedTitle');

            const page1Css = stats.compilation
              .getAsset('default-split/page1.css')!
              .source.source()
              .toString();
            const page2Css = stats.compilation
              .getAsset('default-split/page2.css')!
              .source.source()
              .toString();
            expect(page1Css).not.toContain('sharedTitle');
            expect(page2Css).not.toContain('sharedTitle');
          });
        },
      }),
    ],
  },
  {
    name: 'named-extract',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'named-extract/[name].js',
      chunkFilename: 'named-extract/[name].js',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'javascript/auto',
          use: [
            rspack.CssExtractRspackPlugin.loader,
            {
              loader: 'css-loader',
              options: {
                esModule: true,
                modules: {
                  namedExport: true,
                  exportLocalsConvention: 'as-is',
                },
              },
            },
          ],
        },
      ],
    },
    optimization: {
      splitChunks: {
        cacheGroups: {
          default: false,
          defaultVendors: false,
          styles: {
            name: 'styles',
            type: 'css/mini-extract',
            chunks: 'all',
            enforce: true,
          },
        },
      },
    },
    plugins: [
      new rspack.CssExtractRspackPlugin({
        filename: 'named-extract/[name].css',
        chunkFilename: 'named-extract/[name].css',
      }),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_NAMED_EXTRACT', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(0);
            const assetNames = stats.compilation.getAssets().map((a) => a.name);
            const jsAssets = assetNames
              .filter((name) => name.endsWith('.js'))
              .sort();
            expect(jsAssets).toEqual([
              'named-extract/main.js',
              'named-extract/page1.js',
              'named-extract/page2.js',
            ]);
            expect(
              stats.compilation.getAsset('named-extract/styles.css'),
            ).toBeDefined();
            expect(
              stats.compilation.getAsset('named-extract/styles.js'),
            ).toBeUndefined();
          });
        },
      }),
    ],
  },
  {
    name: 'named-compat',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'named-compat/[name].js',
      chunkFilename: 'named-compat/[name].js',
      cssFilename: 'named-compat/[name].css',
      cssChunkFilename: 'named-compat/[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    optimization: {
      splitChunks: {
        cacheGroups: {
          default: false,
          defaultVendors: false,
          styles: {
            name: 'styles',
            test: /\.css$/,
            chunks: 'all',
            enforce: true,
          },
        },
      },
    },
    plugins: [
      new rspack.experiments.CssCompatPlugin(),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_NAMED_COMPAT', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(0);
            const assetNames = stats.compilation.getAssets().map((a) => a.name);
            const jsAssets = assetNames
              .filter((name) => name.endsWith('.js'))
              .sort();
            expect(jsAssets).toEqual([
              'named-compat/main.js',
              'named-compat/page1.js',
              'named-compat/page2.js',
            ]);
            expect(
              stats.compilation.getAsset('named-compat/styles.css'),
            ).toBeDefined();
            expect(
              stats.compilation.getAsset('named-compat/styles.js'),
            ).toBeUndefined();
          });
        },
      }),
    ],
  },
]);
