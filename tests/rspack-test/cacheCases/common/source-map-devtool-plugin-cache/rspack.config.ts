import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const PLUGIN_NAME = 'rspack.SourceMapDevToolPlugin';

const expected = [
  { hits: 0, misses: 2 },
  { hits: 2, misses: 0 },
  { hits: 1, misses: 1 },
];
let updateIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  devtool: false,
  // SWC emits a SourceMapSource with a complete map, so DevTool skips its cache.
  // Keep assets unminified to test map reuse across compiler restarts.
  optimization: { minimize: false },
  output: {
    filename: 'bundle.js',
    chunkFilename: '[name].chunk.js',
  },
  cache: {
    type: 'persistent',
  },
  plugins: [
    new rspack.SourceMapDevToolPlugin({
      filename: '[file].map',
      append: () => `\n//# sourceMappingURL=[url]?build=${updateIndex}`,
      moduleFilenameTemplate: 'shared-name',
      fallbackModuleFilenameTemplate: '[resource-path]',
    }),
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('CheckDevtoolSource', (compilation) => {
          compilation.hooks.afterProcessAssets.tap('CheckDevtoolSource', () => {
            const contents = new Map<string, string>();
            for (const asset of compilation.getAssets()) {
              if (asset.name.endsWith('.map')) {
                const map = JSON.parse(asset.source.source().toString());
                for (const [i, name] of map.sources.entries()) {
                  if (contents.has(name)) {
                    expect(map.sourcesContent[i]).toBe(contents.get(name));
                  }
                  contents.set(name, map.sourcesContent[i]);
                }
              }
              if (!asset.name.endsWith('.js')) continue;
              expect(asset.source.map()).toBeNull();
              const text = asset.source.source().toString();
              expect(text.match(/sourceMappingURL=/g)).toHaveLength(1);
              expect(text).toContain(
                `sourceMappingURL=${asset.name}.map?build=${updateIndex}`,
              );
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
