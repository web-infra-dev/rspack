import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const payload = path.join(import.meta.dirname, 'payload.js');

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap(
        'test',
        (_compilation, { normalModuleFactory }) => {
          normalModuleFactory.hooks.resolveForScheme
            .for('fixture')
            .tap('test', (resourceData) => {
              resourceData.path = payload;
              return true;
            });
        },
      );
      compiler.hooks.afterCompile.tap('test', (compilation) => {
        expect(compilation.fileDependencies.has(payload)).toBe(false);
      });
    }),
  ],
});
