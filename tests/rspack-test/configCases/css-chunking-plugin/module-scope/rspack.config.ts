import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default ['native', 'extract'].map((name) => {
  const extract = name === 'extract';
  const cssFilename = name + '-[id].css';

  return defineConfig({
    name,
    target: 'web',
    mode: 'production',
    experiments: { css: !extract },
    entry: {
      base: './shared.css',
      local: extract
        ? ['./shared.css', './panel.module.less', './button.MODULES.styl']
        : ['./shared.css', './theme.css'],
      global: ['./shared.css', extract ? './theme.css' : './page.module.css'],
    },
    output: { filename: name + '-[name].js', cssFilename },
    optimization: { splitChunks: false },
    module: {
      rules: extract
        ? [
            {
              test: /\.(css|less|styl)$/,
              type: 'javascript/auto',
              use: [
                rspack.CssExtractRspackPlugin.loader,
                {
                  loader: 'css-loader',
                  options: { modules: { auto: true } },
                },
              ],
            },
          ]
        : [
            // Both explicit types override the filename convention.
            { test: /theme\.css$/, type: 'css/module' },
            { test: /(shared|page\.module)\.css$/, type: 'css' },
          ],
    },
    plugins: [
      ...(extract
        ? [new rspack.CssExtractRspackPlugin({ filename: cssFilename })]
        : []),
      new rspack.experiments.CssChunkingPlugin(),
      definePlugin(function () {
        this.hooks.done.tap('CheckCssScope', ({ compilation }) => {
          const files = (entry: string) =>
            compilation.entrypoints
              .get(entry)!
              .getFiles()
              .filter((file) => file.endsWith('.css'));
          // Only the local stylesheet can join the file shared by all entries.
          expect(files('base')).toHaveLength(1);
          expect(files('local')).toEqual(files('base'));
          expect(files('global')).toHaveLength(2);
          expect(files('global')).toContain(files('base')[0]);
        });
      }),
    ],
  });
});
