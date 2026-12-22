import { defineConfig, definePlugin } from '@rspack/cli';
import type { Module } from '@rspack/core';

const name = 'SharedModuleIdentifier';

export default defineConfig({
  mode: 'development',
  resolve: { alias: { ignored: false } },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap(
          name,
          (compilation, { normalModuleFactory }) => {
            // Let the ignored RawModule claim its ID before the NormalModule.
            const ignoredId = new Promise<string>((resolve) => {
              const onModule = (module: Module) => {
                const id = module.identifier();
                if (id.startsWith('ignored|')) resolve(id);
              };
              compilation.hooks.succeedModule.tap(name, onModule);
              compilation.hooks.stillValidModule.tap(name, onModule);
            });
            normalModuleFactory.hooks.afterResolve.tapPromise(
              name,
              async (data) => {
                if (data.request === './normal.js') {
                  data.createData!.request = await ignoredId;
                }
              },
            );

            const built = new Set<string>();
            compilation.hooks.buildModule.tap(name, (module) => {
              const id = module.identifier();
              expect(built.has(id)).toBe(false);
              built.add(id);
            });
          },
        );
      },
    }),
  ],
});
