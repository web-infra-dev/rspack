import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

export default defineConfig({
  entry: {
    a: './a',
    b: './b',
  },
  target: 'web',
  output: {
    filename: '[name].js',
  },
  optimization: {
    chunkIds: 'named',
    runtimeChunk: 'single',
  },
  plugins: [
    {
      apply(compiler: Compiler) {
        // Entry chunks only reach the `runtimeModule` hook in this mode.
        if (compiler.options.experiments.runtimeMode !== 'rspack') return;
        const chunks: (string | undefined)[] = [];
        compiler.hooks.compilation.tap('CheckName', (compilation) => {
          compilation.hooks.runtimeModule.tap('CheckName', (module, chunk) => {
            if (module.name === 'chunk_prefetch_startup') {
              chunks.push(chunk.name);
            }
          });
        });
        compiler.hooks.done.tap('CheckName', () => {
          expect(chunks.sort()).toEqual(['a', 'b']);
        });
      },
    },
  ],
});
