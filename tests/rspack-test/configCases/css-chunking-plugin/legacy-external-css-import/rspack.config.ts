import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  target: 'web',
  mode: 'development',
  output: {
    filename: '[name].js',
    chunkFilename: '[name].js',
    cssFilename: '[name].css',
    cssChunkFilename: '[name].css',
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
        extShared: {
          name: 'ext-shared',
          chunks: 'async',
          enforce: true,
          test(module) {
            return module.identifier().includes('ext-async.css');
          },
        },
      },
    },
  },
  plugins: [
    new rspack.experiments.LegacyCssChunkingPlugin({
      ignoreOrder: false,
    }),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('ASSERT_EXTERNAL_CSS_IMPORT', (stats) => {
          expect(stats.compilation.warnings).toHaveLength(0);

          const mainCss = stats.compilation
            .getAsset('main.css')
            ?.source.source()
            .toString();
          expect(mainCss).toBeDefined();
          const importIndex = mainCss!.indexOf('@import');
          const normalIndex = mainCss!.indexOf('.normal-rule');
          const localIndex = mainCss!.indexOf('.local-rule');
          expect(importIndex).toBeGreaterThanOrEqual(0);
          expect(normalIndex).toBeGreaterThan(importIndex);
          expect(localIndex).toBeGreaterThan(importIndex);

          const extSharedCss = stats.compilation
            .getAsset('ext-shared.css')
            ?.source.source()
            .toString();
          expect(extSharedCss).toBeDefined();
          expect(extSharedCss).toContain('@import');
          expect(extSharedCss).toContain('ext-async.css');
          expect(stats.compilation.getAsset('ext-shared.js')).toBeUndefined();
        });
      },
    }),
  ],
});
