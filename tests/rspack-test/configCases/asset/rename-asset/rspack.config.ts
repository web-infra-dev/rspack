import { type Compiler, sources } from '@rspack/core';
import { defineConfig } from '@rspack/cli';

class Plugin {
  apply(compiler: Compiler) {
    compiler.hooks.compilation.tap('Test', (compilation) => {
      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: -100,
        },
        () => {
          // Warm the reverse index so both renames exercise its owner updates.
          const temporarySource = new sources.RawSource('');
          for (let i = 0; i < 64; i++) {
            compilation.emitAsset('temporary.txt', temporarySource);
            compilation.deleteAsset('temporary.txt');
          }

          const chunks = [...compilation.chunks];
          const owner = chunks.find((chunk) => chunk.files.has('chunk.js'));
          expect(owner).toBeDefined();

          compilation.renameAsset('chunk.js', 'intermediate.js');
          expect(owner?.files.has('intermediate.js')).toBe(true);
          compilation.renameAsset('intermediate.js', 'renamed.js');

          for (const chunk of chunks) {
            expect(chunk.files.has('chunk.js')).toBe(false);
            expect(chunk.files.has('intermediate.js')).toBe(false);
            expect(chunk.files.has('renamed.js')).toBe(chunk === owner);
          }
        },
      );
    });
  }
}

export default defineConfig({
  externals: {
    fs: 'node-commonjs fs',
    path: 'node-commonjs path',
  },
  context: import.meta.dirname,
  output: {
    chunkFilename: 'chunk.js',
  },
  plugins: [new Plugin()],
});
