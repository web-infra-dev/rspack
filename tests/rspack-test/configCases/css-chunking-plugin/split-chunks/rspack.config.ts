import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default ['native', 'extract', 'max-size'].map((name) => {
  const extract = name === 'extract';
  const maxSize = name === 'max-size';
  const cssFilename = name + '-[id].css';
  const styles = ['./local.css', './vendor.css'];

  return defineConfig({
    name,
    mode: 'production',
    target: 'web',
    experiments: { css: !extract },
    entry: { app: styles, 'pages/legacy': styles },
    output: { filename: name + '-[name].js', cssFilename },
    module: {
      rules: extract
        ? [
            {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [rspack.CssExtractRspackPlugin.loader, 'css-loader'],
            },
          ]
        : [{ test: /\.css$/, type: 'css' }],
    },
    optimization: {
      minimize: false,
      splitChunks: {
        chunks: 'all',
        minSize: 0,
        maxSize: maxSize ? 32 : undefined,
        cacheGroups: {
          default: false,
          defaultVendors: false,
          vendor: maxSize
            ? false
            : { test: /vendor\.css$/, type: /^css/, enforce: true },
        },
      },
    },
    plugins: [
      ...(extract
        ? [new rspack.CssExtractRspackPlugin({ filename: cssFilename })]
        : []),
      new rspack.experiments.CssChunkingPlugin({ nextjs: true }),
      definePlugin(function () {
        this.hooks.thisCompilation.tap('CheckCssChunks', (compilation) => {
          compilation.hooks.processAssets.tap('CheckCssChunks', () => {
            const files = (entry: string) =>
              compilation.entrypoints
                .get(entry)!
                .getFiles()
                .filter((file) => file.endsWith('.css'));
            // Both entries use the same modules. Only the app chunk is protected.
            expect(files('app')).toHaveLength(1);
            expect(files('pages/legacy')).toHaveLength(2);
            const css = compilation.getAsset(files('app')[0])!.source.source();
            expect(css.toString()).toMatch(/green[\s\S]*blue/);
          });
        });
      }),
    ],
  });
});
