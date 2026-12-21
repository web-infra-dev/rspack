import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  entry: {},
  plugins: [
    definePlugin((compiler) => {
      const { ConcatSource, SourceMapSource } = compiler.rspack.sources;
      compiler.hooks.thisCompilation.tap('ConcatSource', (compilation) => {
        compilation.hooks.processAssets.tap('ConcatSource', () => {
          const input = new SourceMapSource('ab\nc', 'main.js', {
            version: 3,
            file: 'main.js',
            sources: ['main.js'],
            sourcesContent: ['a\nc'],
            names: [],
            mappings: 'AAAA,CCAA;ADCA',
          });
          compilation.emitAsset('main.js', new ConcatSource('let ', input));
          const asset = compilation.getAsset('main.js')!;
          const { source, map } = asset.source.sourceAndMap({ columns: true });
          expect(source).toBe('let ab\nc');
          expect(map?.mappings).toBe('IAAA,C;AACA');
          expect(map?.sources).toEqual(['main.js']);
          expect(map?.sourcesContent).toEqual(['a\nc']);
        });
      });
    }),
  ],
});
