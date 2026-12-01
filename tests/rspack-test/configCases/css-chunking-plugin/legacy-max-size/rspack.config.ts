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
      chunks: 'all',
      cacheGroups: {
        default: false,
        defaultVendors: false,
        styles: {
          name: 'styles',
          test: /\.css$/,
          chunks: 'all',
          minChunks: 1,
          minSize: 200,
          maxSize: 900,
          priority: 10,
        },
      },
    },
  },
  plugins: [
    new rspack.experiments.LegacyCssChunkingPlugin(),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('ASSERT_MAX_SIZE', (stats) => {
          expect(stats.compilation.warnings).toHaveLength(0);
          const assets = stats.compilation.getAssets();
          const stylesCssAssets = assets.filter(
            (asset) =>
              asset.name.startsWith('styles') && asset.name.endsWith('.css'),
          );
          const stylesJsAssets = assets.filter(
            (asset) =>
              asset.name.startsWith('styles') && asset.name.endsWith('.js'),
          );

          expect(stylesCssAssets.length).toBeGreaterThanOrEqual(2);
          expect(stylesJsAssets).toHaveLength(0);

          const combinedCss = stylesCssAssets
            .map((asset) => asset.source.source().toString())
            .join('\n');
          expect(combinedCss).toContain('aClass');
          expect(combinedCss).toContain('bClass');
          expect(combinedCss).toContain('cClass');
        });
      },
    }),
  ],
});
