import { defineConfig, definePlugin } from '@rspack/cli';

const PLUGIN_NAME = 'rspack.SourceMapDevToolPlugin';

let updateIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  devtool: [
    { type: 'javascript', use: 'source-map' },
    { type: 'css', use: 'hidden-source-map' },
  ],
  output: {
    filename: 'bundle.js',
    cssFilename: 'bundle.css',
    chunkFilename: '[name].chunk.js',
  },
  module: {
    generator: { css: { exportsOnly: false } },
    rules: [{ test: /\.css$/, type: 'css' }],
  },
  cache: {
    type: 'persistent',
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('CheckDevtoolSource', (compilation) => {
          compilation.hooks.afterProcessAssets.tap('CheckDevtoolSource', () => {
            const css = compilation.getAsset('bundle.css')!;
            expect(css.source.source().toString()).not.toContain(
              'sourceMappingURL=',
            );
            expect(compilation.getAsset('bundle.css.map')).toBeDefined();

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
          const s = stats.toJson({
            all: false,
            logging: 'verbose',
          });

          const logEntries = s.logging?.[PLUGIN_NAME]?.entries ?? [];
          const cacheCounts = logEntries.flatMap((entry) => {
            if (entry.type !== 'cache') return [];
            const match = entry.message?.match(
              /source map persistent cache: [\d.]+% \((\d+)\/(\d+)\)/,
            );
            return match ? [[Number(match[1]), Number(match[2])]] : [];
          });

          const expectedHits = [
            [0, 0],
            [2, 1],
            // Updating the entry chunk invalidates its JavaScript and CSS maps.
            [1, 0],
          ];
          const [javascriptHits, cssHits] = expectedHits[updateIndex];
          expect(cacheCounts).toEqual([
            [javascriptHits, 2],
            [cssHits, 1],
          ]);

          updateIndex++;
        });
      },
    }),
  ],
});
