import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const observeImports = definePlugin({
  apply(compiler) {
    const name = 'ObserveImports';
    compiler.hooks.normalModuleFactory.tap(name, (factory) => {
      let calls = 0;
      factory.hooks.afterResolve.tap(name, ({ request }) => {
        if (request === 'shared') calls++;
      });
      compiler.hooks.finishMake.tap(name, () => {
        expect(calls).toBe(2);
      });
    });
  },
});

export default defineConfig(
  ['plain', 'issuer', 'hook'].map((mode) => ({
    cache: false as const,
    resolve: { alias: { shared: './value.js' } },
    module: {
      rules:
        mode === 'issuer'
          ? [
              {
                test: /value\.js$/,
                oneOf: [{ issuer: /sibling\.js$/, type: 'asset/source' }],
              },
            ]
          : [],
    },
    plugins: [
      new rspack.DefinePlugin({ AS_SOURCE: JSON.stringify(mode === 'issuer') }),
      mode === 'hook' && observeImports,
    ],
  })),
);
