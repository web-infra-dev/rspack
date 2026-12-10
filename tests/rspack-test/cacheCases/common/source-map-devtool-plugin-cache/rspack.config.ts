import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const PLUGIN_NAME = 'rspack.SourceMapDevToolPlugin';

let updateIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  devtool: false,
  output: {
    filename: 'bundle.js',
    chunkFilename: '[name].chunk.js',
  },
  cache: {
    type: 'persistent',
  },
  plugins: [
    new rspack.SourceMapDevToolPlugin({
      test: /^bundle\.js$/,
      filename: '[file].map',
    }),
    new rspack.SourceMapDevToolPlugin({
      test: /\.chunk\.js$/,
      filename: '[file].map',
    }),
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
          const s = stats.toJson({
            all: false,
            logging: 'verbose',
          });

          const logEntries = s.logging?.[PLUGIN_NAME]?.entries ?? [];
          const hitCounts = logEntries
            .filter((entry) => entry.type === 'cache')
            .map((entry) => entry.message?.match(/\((\d+\/\d+)\)$/)?.[1]);
          // The first plugin maps the entry and the second maps the async chunk.
          const expected = [
            ['0/1', '0/1'], // Empty cache.
            ['1/1', '1/1'], // Fresh compiler, unchanged inputs.
            ['0/1', '1/1'], // Only file.js changed.
          ];
          expect(hitCounts).toEqual(expected[updateIndex]);
          updateIndex++;
        });
      },
    }),
  ],
});
