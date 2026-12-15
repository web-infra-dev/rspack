import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  entry: { d: './d.js' },
  plugins: [
    definePlugin((compiler) => {
      let checked = false;
      compiler.hooks.afterCompile.tap('NamedChunks', ({ namedChunks }) => {
        expect(namedChunks.get('d')?.name).toBe('d');
        expect(namedChunks.has('d')).toBe(true);
        expect(namedChunks.has('missing')).toBe(false);
        expect(namedChunks.size).toBe(1);
        checked = true;
      });
      compiler.hooks.done.tap('NamedChunks', () => {
        expect(checked).toBe(true);
      });
    }),
  ],
});
