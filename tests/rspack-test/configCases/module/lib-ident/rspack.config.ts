import { join, normalize } from 'node:path';
import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

const query = '?raw/child?x=1';

class Plugin {
  apply(compiler: Compiler) {
    compiler.hooks.finishMake.tap('PLUGIN', (compilation) => {
      const entry = compilation.entries.get('main')!;
      const [plain, queried] = entry.dependencies;
      const entryModule = compilation.moduleGraph.getModule(plain)!;
      expect(
        normalize(
          entryModule.libIdent({
            context: import.meta.dirname,
          })!,
        ),
      ).toEqual('index.js');

      const queriedModule = compilation.moduleGraph.getModule(queried)!;
      const resource = join(import.meta.dirname, 'index.js');
      expect(queriedModule.libIdent({ context: import.meta.dirname })).toBe(
        `./index.js${query}`,
      );
      expect(queriedModule.libIdent({ context: resource })).toBe(`./.${query}`);

      // A matching context must never consume any part of the query.
      expect(queriedModule.libIdent({ context: `${resource}?raw` })).toBe(
        `../index.js${query}`,
      );
      expect(queriedModule.libIdent({ context: resource + query })).toBe(
        `../../index.js${query}`,
      );
    });
  }
}

export default defineConfig({
  context: import.meta.dirname,
  entry: {
    main: ['./index.js', `./index.js${query}`],
  },
  plugins: [new Plugin()],
});
