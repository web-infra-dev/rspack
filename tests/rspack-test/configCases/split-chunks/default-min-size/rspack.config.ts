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
    optimization: { splitChunks: { minSize } },
    plugins: [
      definePlugin((compiler) => {
        const { splitChunks } = compiler.options.optimization;
        if (!splitChunks) throw new Error('Expected splitChunks');
        compiler.hooks.afterEnvironment.tap('AddWasm', () => {
          splitChunks.defaultSizeTypes!.push('wasm');
        });
        compiler.hooks.done.tap('CheckMinSize', ({ compilation }) => {
          expect(splitChunks.minSize).toEqual(
            minSize ?? {
              javascript: 20000,
              css: 0,
              unknown: 20000,
              wasm: 20000,
            },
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
