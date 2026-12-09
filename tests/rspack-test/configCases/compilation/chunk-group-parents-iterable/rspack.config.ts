import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

const PLUGIN_NAME = 'plugin';

const names = (groups: Iterable<{ name?: string }>) =>
  [...groups].map((group) => group.name).sort();

class Plugin {
  apply(compiler: Compiler) {
    compiler.hooks.compilation.tap(PLUGIN_NAME, (compilation) => {
      compilation.hooks.processAssets.tap(PLUGIN_NAME, () => {
        for (const chunkGroup of compilation.chunkGroups) {
          expect(names(chunkGroup.parentsIterable)).toEqual(
            names(chunkGroup.getParents()),
          );
        }
        expect(
          names(compilation.namedChunkGroups.get('shared')!.parentsIterable),
        ).toEqual(['main', 'other']);
        expect(
          names(compilation.entrypoints.get('main')!.parentsIterable),
        ).toEqual([]);
      });
    });
  }
}

export default defineConfig({
  entry: {
    main: './index.js',
    other: './other.js',
  },
  output: {
    filename: '[name].js',
  },
  plugins: [new Plugin()],
});
