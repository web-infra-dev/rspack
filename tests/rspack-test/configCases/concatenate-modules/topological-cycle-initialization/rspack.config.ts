import { defineConfig } from '@rspack/cli';

function copies(name: string, entry: Record<string, string>, internal = false) {
  return defineConfig({
    mode: 'production',
    entry,
    output: { filename: `${name}-[name].js` },
    resolve: internal
      ? { alias: { './add$': './cyclic-add.js', './tax$': './lazy-tax.js' } }
      : {},
    optimization: { minimize: false, splitChunks: false },
  });
}

export default defineConfig([
  {
    mode: 'production',
    entry: { a: './a', b: './b' },
    output: { filename: 'shared-[name].js' },
    optimization: {
      minimize: false,
      splitChunks: {
        chunks: 'all',
        cacheGroups: {
          common: {
            name: 'common',
            test: /[\\/](price|tax|add)\.js$/,
            enforce: true,
          },
        },
      },
    },
  },
  copies('copy', { a: './a', b: './require.cjs' }),
  copies('multi', { a: './load.cjs?a', b: './load.cjs?b', c: './require.cjs' }),
  // Moving the A copy must preserve the price/add cycle in the other entries.
  copies('internal', { a: './a', b: './require.cjs' }, true),
  copies('both', { a: './both', b: './load.cjs?b', c: './load.cjs?c' }, true),
  {
    mode: 'production',
    entry: ['./start', './reader'],
    output: { filename: 'nested.js' },
    optimization: { minimize: false, splitChunks: false },
  },
]);
