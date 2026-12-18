import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  cache: false,
  resolve: {
    alias: { shared: './esm.js' },
    byDependency: {
      commonjs: { alias: { shared: './common.js' } },
    },
  },
  module: {
    rules: [
      {
        test: /custom\.js$/,
        resolve: { alias: { shared: './override.js' } },
      },
    ],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const name = 'SharedPackage';
        compiler.hooks.normalModuleFactory.tap(name, (factory) => {
          let calls = 0;
          factory.hooks.afterResolve.tap(name, ({ request }) => {
            if (request === 'shared') calls++;
          });
          compiler.hooks.finishMake.tap(name, () => {
            expect(calls).toBe(5);
          });
        });
      },
    }),
  ],
});
