import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  output: { filename: '[name].js', chunkFilename: '[name].js' },
  optimization: {
    moduleIds: 'named',
    chunkIds: 'named',
    usedExports: false,
    concatenateModules: false,
    removeAvailableModules: false,
  },
  plugins: [
    definePlugin((compiler) => {
      let initial = true;
      compiler.hooks.done.tap('ReusedChunkId', ({ compilation }) => {
        if (initial) {
          initial = false;
          return;
        }
        const manifest = compilation
          .getAssets()
          .find((asset) => asset.name.endsWith('.hot-update.json'));
        expect(manifest).toBeDefined();
        expect(JSON.parse(manifest!.source.source().toString()).c).toContain(
          'page',
        );
      });
    }),
  ],
});
