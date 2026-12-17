import type { Chunk, Module, RawSplitChunksOptions } from '@rspack/binding';
import { type Compiler, rspack } from '@rspack/core';
import { expect, it } from 'rstack/test';

it('decodes chunks per module and returns names in batch order', () => {
  const plugin = new rspack.optimize.SplitChunksPlugin({
    cacheGroups: {
      shared: {
        name(module, chunks, key) {
          const chunkNames = chunks.map((chunk) => chunk.name);
          return [key, module.identifier(), ...chunkNames].join('/');
        },
      },
    },
  });
  const compiler = { options: { mode: 'production' } } as Compiler;
  const options = plugin.raw(compiler).options as RawSplitChunksOptions;
  const nameBatch = options.cacheGroups![0].nameBatch!;

  const names = nameBatch({
    modules: [
      { identifier: () => 'first' },
      { identifier: () => 'second' },
    ] as Module[],
    chunks: [{ name: 'a' }, { name: 'b' }] as Chunk[],
    // Offsets [0, 2, 3] select [b, a] and [b] from the chunk indices.
    chunkData: new Uint32Array([0, 2, 3, 1, 0, 1]),
    cacheGroupKey: 'shared',
  });
  expect(names).toEqual(['shared/first/b/a', 'shared/second/b']);
});
