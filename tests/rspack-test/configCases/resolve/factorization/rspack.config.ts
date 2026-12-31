import { defineConfig, definePlugin } from '@rspack/cli';
import { type Configuration, rspack } from '@rspack/core';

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

const externalByIssuer: Configuration['externals'] = [
  { unrelated: 'commonjs unrelated' },
  ({ request, contextInfo }, callback) => {
    if (request === 'shared' && contextInfo?.issuer.endsWith('sibling.js')) {
      return callback(undefined, 'var "external"');
    }
    return callback();
  },
];

export default defineConfig(
  ['plain', 'issuer', 'hook', 'external'].map((mode) => ({
    cache: false as const,
    externals:
      mode === 'external'
        ? externalByIssuer
        : { unrelated: 'commonjs unrelated' },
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
          : [{ test: /\.css$/, issuer: /sibling\.js$/, type: 'asset/source' }],
    },
    plugins: [
      new rspack.DefinePlugin({
        EXPECTED: JSON.stringify(
          mode === 'issuer'
            ? 'export default "value";'
            : mode === 'external'
              ? 'external'
              : 'value',
        ),
      }),
      mode === 'hook' && observeImports,
    ],
  })),
);
