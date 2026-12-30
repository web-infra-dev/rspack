import { defineConfig } from '@rspack/cli';
import type { Compiler, NormalModule } from '@rspack/core';
import { join, sep } from 'node:path';

class Plugin {
  apply(compiler: Compiler) {
    compiler.hooks.finishMake.tap('PLUGIN', (compilation) => {
      const entry = compilation.entries.get('main')!;
      const modules = entry.dependencies.map(
        (dependency) =>
          compilation.moduleGraph.getModule(dependency) as NormalModule,
      );
      const index = join(import.meta.dirname, 'index.js');
      const dir = join(import.meta.dirname, 'dir') + sep;
      const dots = join(import.meta.dirname, 'nested') + sep + '..';
      const resource = join(import.meta.dirname, 'loader.mjs');
      expect(modules.map((module) => module.matchResource)).toEqual([
        index,
        dir,
        dots,
      ]);
      expect(modules.map((module) => module.userRequest)).toEqual([
        `${index}!=!${resource}`,
        `${dir}.webpack[javascript/auto]!=!${resource}?dir`,
        `${dots}.rspack[javascript/auto]!=!${resource}?dots`,
      ]);
      expect(modules[1].libIdent({ context: import.meta.dirname })).toBe(
        './dir/.webpack[javascript/auto]!=!./loader.mjs?dir',
      );
    });
  }
}

export default defineConfig({
  context: import.meta.dirname,
  entry: {
    main: [
      './index.js!=!./loader.mjs',
      './dir/.webpack[javascript/auto]!=!./loader.mjs?dir',
      './sub/../nested/...rspack[javascript/auto]!=!./loader.mjs?dots',
    ],
  },
  plugins: [new Plugin()],
});
