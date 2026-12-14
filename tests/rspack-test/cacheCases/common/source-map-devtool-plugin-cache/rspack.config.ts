import { defineConfig, definePlugin } from '@rspack/cli';

const PLUGIN_NAME = 'rspack.SourceMapDevToolPlugin';

const expected = [
  { hits: 0, misses: 2 },
  { hits: 2, misses: 0 },
  { hits: 1, misses: 1 },
];
let updateIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  devtool: 'source-map',
  output: {
    filename: 'bundle.js',
    chunkFilename: '[name].chunk.js',
  },
  cache: {
    type: 'persistent',
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('CheckDevtoolSource', (compilation) => {
          compilation.hooks.afterProcessAssets.tap('CheckDevtoolSource', () => {
            for (const asset of compilation.getAssets()) {
              if (!asset.name.endsWith('.js')) continue;
              expect(asset.source.map()).toBeNull();
              const text = asset.source.source().toString();
              expect(text.match(/sourceMappingURL=/g)).toHaveLength(1);
              expect(text).toContain(`sourceMappingURL=${asset.name}.map`);
            }
          });
        });
        compiler.hooks.done.tap('SourceMapPersistentCacheTest', (stats) => {
          const { cacheInfo } = stats.toJson({
            all: false,
            cacheInfo: true,
          });
          const counts = cacheInfo?.[`${compiler.compilerPath}|${PLUGIN_NAME}`];
          expect(counts).toMatchObject(expected[updateIndex]);
          updateIndex++;
        });
      },
    }),
  ],
});
