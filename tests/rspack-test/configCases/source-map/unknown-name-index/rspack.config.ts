import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  entry: {},
  plugins: [
    definePlugin((compiler) => {
      const { ConcatSource, SourceMapSource } = compiler.rspack.sources;
      compiler.hooks.thisCompilation.tap('UnknownNameIndex', (compilation) => {
        compilation.hooks.processAssets.tap('UnknownNameIndex', () => {
          // The mapping refers to name 1, but the map only has name 0.
          const input = new SourceMapSource('x', 'main.js', {
            version: 3,
            file: 'main.js',
            sources: ['main.js'],
            sourcesContent: ['x'],
            names: ['x'],
            mappings: 'AAAAC',
          });
          compilation.emitAsset('main.js', new ConcatSource(input));
          const asset = compilation.getAsset('main.js')!;
          const { source, map } = asset.source.sourceAndMap({ columns: true });
          expect(source).toBe('x');
          expect(map?.names).toEqual(['x']);
          expect(map?.mappings).toBe('AAAA');
        });
      });
    }),
  ],
});
