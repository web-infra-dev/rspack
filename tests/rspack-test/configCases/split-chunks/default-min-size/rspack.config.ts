import { defineConfig, definePlugin } from '@rspack/cli';

export default [undefined, 20000, { css: 20000 }].map((minSize, i) =>
  defineConfig({
    mode: 'production',
    entry: '../min-size-reduction-types/index.js',
    output: { chunkFilename: `${i}-[id].js` },
    module: {
      rules: [{ test: /\.css$/, type: 'css' }],
      generator: { css: { exportsOnly: false } },
    },
    optimization: {
      splitChunks: { minSize, defaultSizeTypes: ['wasm', '...'] },
    },
    plugins: [
      definePlugin((compiler) => {
        compiler.hooks.done.tap('CheckMinSize', ({ compilation }) => {
          const { splitChunks } = compiler.options.optimization;
          expect(splitChunks && splitChunks.minSize).toEqual(
            minSize ?? { javascript: 20000, css: 0, unknown: 20000 },
          );
          const css = compilation
            .getAssets()
            .filter(({ name }) => name.endsWith('.css'));
          expect(css).toHaveLength(minSize === undefined ? 1 : 2);
        });
      }),
    ],
  }),
);
