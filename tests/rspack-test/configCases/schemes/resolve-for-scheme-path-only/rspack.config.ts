import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const payload = path.join(import.meta.dirname, 'payload.js');
const actual = path.join(import.meta.dirname, 'actual.js');
const virtual = path.join(import.meta.dirname, 'virtual.js');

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
          normalModuleFactory.hooks.resolveForScheme
            .for('mapped')
            .tap('test', (resourceData) => {
              resourceData.resource = virtual;
              resourceData.path = actual;
              return true;
            });
        },
      );
      compiler.hooks.afterCompile.tap('test', (compilation) => {
        expect(compilation.fileDependencies.has(payload)).toBe(false);
        expect(compilation.fileDependencies.has(actual)).toBe(true);
      });
    }),
  ],
});
