import { defineConfig, definePlugin } from '@rspack/cli';

const name = 'LateHookRegistration';

export default defineConfig({
  entry: 'data:text/javascript,export default 42',
  plugins: [
    definePlugin((compiler) => {
      const onModule = rstest.fn();
      compiler.hooks.compilation.tap(
        name,
        (compilation, { normalModuleFactory }) => {
          normalModuleFactory.hooks.beforeResolve.tapPromise(name, async () => {
            await Promise.resolve();
            compilation.hooks.succeedModule.tap(name, onModule);
            compilation.hooks.stillValidModule.tap(name, onModule);
          });
        },
      );
      compiler.hooks.done.tap(name, () => {
        expect(onModule).toHaveBeenCalledTimes(1);
      });
    }),
  ],
});
