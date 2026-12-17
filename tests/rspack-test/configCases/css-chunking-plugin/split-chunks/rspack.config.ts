import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default ['native', 'extract'].map((name) => {
  const extract = name === 'extract';
  const cssFilename = name + '-[id].css';

  return defineConfig({
    name,
    mode: 'production',
    target: 'web',
    experiments: { css: !extract },
    entry: { app: ['./local.css', 'dep/vendor.css'] },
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
    optimization: { minimize: false, splitChunks: { chunks: 'all' } },
    plugins: [
      ...(extract
        ? [new rspack.CssExtractRspackPlugin({ filename: cssFilename })]
        : []),
      new rspack.experiments.CssChunkingPlugin(),
      definePlugin(function () {
        this.hooks.thisCompilation.tap('CheckCssChunks', (compilation) => {
          compilation.hooks.processAssets.tap('CheckCssChunks', () => {
            const files = compilation.entrypoints
              .get('app')!
              .getFiles()
              .filter((file) => file.endsWith('.css'));
            expect(files).toHaveLength(1);
            const css = compilation.getAsset(files[0])!.source.source();
            expect(css.toString()).toMatch(/green[\s\S]*blue/);
          });
        });
      }),
    ],
  });
});
