import { defineConfig, definePlugin } from '@rspack/cli';
import { ContextModule } from '@rspack/core';
import { utimes } from 'node:fs/promises';
import path from 'node:path';

let compilerIndex = 0;
let contextIdentifier: string | undefined;

export default defineConfig({
  snapshot: {
    module: { timestamp: false, hash: true },
    contextModule: { timestamp: true, hash: false },
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const built: string[] = [];
        const restored: string[] = [];
        // Keep both timestamps outside the filesystem accuracy window.
        compiler.hooks.beforeRun.tapPromise(
          'ContextModuleTimestampTest',
          async () => {
            if (compilerIndex !== 0 && compilerIndex !== 2) return;
            const time = new Date(
              compilerIndex === 0 ? '2000-01-01' : '2000-01-02',
            );
            await utimes(
              path.join(compiler.context, 'context/value.js'),
              time,
              time,
            );
          },
        );
        compiler.hooks.compilation.tap(
          'ContextModuleTimestampTest',
          (compilation) => {
            compilation.hooks.buildModule.tap(
              'ContextModuleTimestampTest',
              (module) => {
                if (module instanceof ContextModule)
                  built.push(module.identifier());
              },
            );
            compilation.hooks.stillValidModule.tap(
              'ContextModuleTimestampTest',
              (module) => {
                if (module instanceof ContextModule)
                  restored.push(module.identifier());
              },
            );
          },
        );
        compiler.hooks.done.tap('ContextModuleTimestampTest', () => {
          if (compilerIndex === 0) {
            expect(built).toHaveLength(1);
            contextIdentifier = built[0];
          }
          if (compilerIndex === 0 || compilerIndex === 2) {
            expect(built).toEqual([contextIdentifier]);
            expect(restored).toEqual([]);
          } else {
            expect(built).toEqual([]);
            expect(restored).toEqual([contextIdentifier]);
          }
          compilerIndex++;
        });
      },
    }),
  ],
});
