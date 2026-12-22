import { defineConfig, definePlugin } from '@rspack/cli';

const pluginName = 'OverlappingReexportsTest';

function createGate(name: string) {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  const wait = () =>
    Promise.race([
      opened,
      new Promise<never>((_, reject) => {
        setTimeout(
          () => reject(new Error(`Timed out waiting for ${name}`)),
          10000,
        ).unref();
      }),
    ]);
  return { open, wait };
}

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap(
        pluginName,
        (_, { normalModuleFactory }) => {
          const fooRequested = createGate('foo.js to be requested');
          const barRequested = createGate('bar.js to be requested');

          normalModuleFactory.hooks.beforeResolve.tapPromise(
            pluginName,
            async ({ request }) => {
              if (request === './use-bar.js') {
                await fooRequested.wait();
              } else if (request === './foo.js') {
                fooRequested.open();
                await barRequested.wait();
              } else if (request === './bar.js') {
                barRequested.open();
              }
            },
          );
        },
      );
    }),
  ],
});
