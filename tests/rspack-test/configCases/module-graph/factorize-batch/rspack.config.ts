import { defineConfig, definePlugin } from '@rspack/cli';

const name = 'FactorizeBatch';

export default defineConfig({
  entry: Array.from({ length: 128 }, (_, i) => `./index.js?${i}`),
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap(
        name,
        (compilation, { normalModuleFactory }) => {
          // Each factory waits for the previous module to finish building.
          // Waiting for the entire batch before starting builds would deadlock.
          const pending: Array<() => void> = [];
          let previousBuild = Promise.resolve();
          normalModuleFactory.hooks.afterResolve.tapPromise(name, () => {
            const ready = previousBuild;
            previousBuild = new Promise<void>((resolve) =>
              pending.push(resolve),
            );
            return ready;
          });
          const releaseNext = () => pending.shift()?.();
          compilation.hooks.succeedModule.tap(name, releaseNext);
          compilation.hooks.stillValidModule.tap(name, releaseNext);
        },
      );
    }),
  ],
});
