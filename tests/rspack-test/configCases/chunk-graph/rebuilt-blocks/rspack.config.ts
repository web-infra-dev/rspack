import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

let rebuilding = false;
export default defineConfig({
  optimization: { mergeDuplicateChunks: false },
  module: {
    rules: [
      {
        test: /index\.js$/,
        loader: './loader.mjs',
        options: { isRebuild: () => rebuilding },
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.finishMake.tapAsync(
        'RebuiltBlocks',
        (compilation, done) => {
          const entry = [...compilation.modules].find(
            (m) => m instanceof NormalModule && m.resource.endsWith('index.js'),
          )!;
          // The persistent cache may already contain the rebuilt module.
          const before = entry.blocks;
          const restored = before.length === 3;
          compilation.hooks.processAssets.tap('RebuiltBlocks', () => {
            const blocks = entry.blocks;
            const { chunkGraph } = compilation;
            expect(blocks[0]).toBe(entry.blocks[0]);
            expect(
              blocks.map((block) => chunkGraph.getBlockChunkGroup(block)?.name),
            ).toEqual(['new', 'old', 'again']);
            if (restored) return;
            expect(blocks[0]).not.toBe(before[0]);
            expect(chunkGraph.getBlockChunkGroup(before[0])).toBeNull();
          });
          if (restored) return done();
          expect(before[0].dependencies[0].request).toBe('./old');
          rebuilding = true;
          compilation.rebuildModule(entry, (err) => {
            rebuilding = false;
            done(err);
          });
        },
      );
    }),
  ],
});
