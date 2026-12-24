import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function copies(
  name: string,
  entry: Configuration['entry'],
  alias: Record<string, string> = {},
) {
  return defineConfig({
    mode: 'production',
    entry,
    output: { filename: `${name}-[name].js` },
    resolve: { alias },
    optimization: { minimize: false, splitChunks: false },
  });
}

const eagerAdd = { './add$': './cyclic-add.js', './tax$': './lazy-tax.js' };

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
  copies('internal', { a: './a', b: './require.cjs' }, eagerAdd),
  copies(
    'both',
    { a: './both', b: './load.cjs?b', c: './load.cjs?c' },
    eagerAdd,
  ),
  copies('nested', ['./start', './reader']),
  copies('overlap', {
    a: './a',
    b: { import: './require.cjs?b', runtime: 'other' },
    c: { import: './require.cjs?c', runtime: 'other' },
  }),
  copies('owners', {
    a: ['./use-parent?left', './use-parent?right'],
    b: './load.cjs',
    c: './require.cjs',
  }),
  copies(
    'lazy',
    { a: './a', b: './require.cjs' },
    { './add$': './lazy-add.js' },
  ),
  copies('deep', ['./start', './reader'], { './rate$': './deep-rate.js' }),
  // Both copies of parent can host the same group in the shared runtime.
  copies('pair', {
    a: { import: './load.cjs?a', runtime: 'common' },
    b: { import: './load.cjs?b', runtime: 'common' },
    c: './require.cjs',
  }),
]);
