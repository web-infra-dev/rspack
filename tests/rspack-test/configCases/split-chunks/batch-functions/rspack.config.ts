import path from 'node:path';
import type { Chunk, Compiler } from '@rspack/core';
import { defineConfig } from '@rspack/cli';

const nameChunkArrays = new Set<Chunk[]>();
const nameCalls: string[] = [];

class AssertBatchCallbacksPlugin {
  apply(compiler: Compiler) {
    compiler.hooks.compilation.tap('AssertBatchCallbacksPlugin', () => {
      nameChunkArrays.clear();
      nameCalls.length = 0;
    });
    compiler.hooks.done.tap('AssertBatchCallbacksPlugin', () => {
      // Batch boundaries and callback order depend on which modules are ready.
      expect(nameCalls.sort()).toEqual([
        'shared-1.js: a,b',
        'shared-1.js: a,b,c',
        'shared-1.js: a,b,c,d',
        'shared-2.js: a,b',
        'shared-2.js: a,b,c',
        'shared-3.js: a,b',
      ]);
      expect(nameChunkArrays.size).toBe(6);
    });
  }
}

export default defineConfig({
  target: 'node',
  entry: {
    a: {
      import: './a',
      layer: 'batch',
    },
    b: {
      import: './b',
      layer: 'batch',
    },
    c: {
      import: './c',
      layer: 'batch',
    },
    d: {
      import: './d',
      layer: 'batch',
    },
  },
  output: {
    filename: '[name].js',
  },
  optimization: {
    concatenateModules: false,
    splitChunks: {
      chunks: 'all',
      minSize: 0,
      minChunks: 2,
      cacheGroups: {
        batch: {
          layer: 'batch',
          test: /shared-[123]\.js/,
          chunks: 'all',
          name(module, chunks, cacheGroupKey) {
            expect(Array.isArray(module)).toBe(false);
            expect(Array.isArray(chunks)).toBe(true);
            expect(cacheGroupKey).toBe('batch');
            nameChunkArrays.add(chunks);
            const filename = path.basename(module.nameForCondition()!);
            const names = chunks.map((chunk) => chunk.name).sort();
            nameCalls.push(`${filename}: ${names.join(',')}`);
            return 'shared';
          },
        },
      },
    },
  },
  plugins: [new AssertBatchCallbacksPlugin()],
});
