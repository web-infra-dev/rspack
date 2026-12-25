import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

const NEW = { built: true, codeGenerated: true, cached: false };
const REUSED = { built: false, codeGenerated: false, cached: true };

let compilerIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  cache: {
    type: 'persistent',
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap('ModuleStatsFlagsTest', (stats) => {
        const { modules } = stats.toJson({
          all: false,
          modules: true,
          cachedModules: true,
        });
        const flags = Object.fromEntries(
          modules!
            .filter((module) => module.name?.endsWith('.js'))
            .map(({ name, built, codeGenerated, cached }) => [
              name,
              { built, codeGenerated, cached },
            ]),
        );
        const builtModules = [...stats.compilation.builtModules]
          .filter((module) => module instanceof NormalModule)
          .map((module) => path.basename(module.resource))
          .sort();

        if (compilerIndex === 0) {
          expect(flags).toEqual({
            './changed.js': NEW,
            './index.js': NEW,
            './stable.js': NEW,
          });
          expect(builtModules).toEqual(['changed.js', 'index.js', 'stable.js']);
        } else if (compilerIndex === 1) {
          expect(flags).toEqual({
            './changed.js': REUSED,
            './index.js': REUSED,
            './stable.js': REUSED,
          });
          expect(builtModules).toEqual([]);
        } else {
          expect(flags).toEqual({
            './changed.js': NEW,
            './index.js': REUSED,
            './stable.js': REUSED,
          });
          expect(builtModules).toEqual(['changed.js']);
        }
        compilerIndex++;
      });
    }),
  ],
});
