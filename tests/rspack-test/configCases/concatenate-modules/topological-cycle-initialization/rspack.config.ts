import { basename } from 'node:path';
import { defineConfig } from '@rspack/cli';
import {
  ConcatenatedModule,
  type Compiler,
  type Configuration,
} from '@rspack/core';

function checkGroups(expected: Record<string, string[]>) {
  return (compiler: Compiler) => {
    compiler.hooks.afterCompile.tap('CheckCopies', (compilation) => {
      for (const [name, members] of Object.entries(expected)) {
        const chunk = compilation.namedChunks.get(name)!;
        const groups = [
          ...compilation.chunkGraph.getChunkModulesIterable(chunk),
        ]
          .filter((m) => m instanceof ConcatenatedModule)
          .map((m) =>
            m.modules
              .map((child) => basename(child.nameForCondition()!))
              .sort(),
          );
        expect(groups).toContainEqual(members);
      }
    });
  };
}

function copies(
  name: string,
  entry: Configuration['entry'],
  alias?: Record<string, string>,
  expected?: Record<string, string[]>,
) {
  return defineConfig({
    mode: 'production',
    entry,
    output: { filename: `${name}-[name].js` },
    resolve: { alias },
    plugins: expected ? [checkGroups(expected)] : [],
    optimization: { minimize: false, splitChunks: false },
  });
}

const cycle = ['add.js', 'price.js', 'tax.js'];
const withParent = ['add.js', 'parent.js', 'price.js', 'tax.js'];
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
  copies(
    'multi',
    { a: './load.cjs?a', b: './load.cjs?b', c: './require.cjs' },
    {},
    { a: withParent, b: withParent, c: cycle },
  ),
  // Moving the A copy must preserve the price/add cycle in the other entries.
  copies('internal', { a: './a', b: './require.cjs' }, eagerAdd),
  copies(
    'both',
    { a: './both', b: './load.cjs?b', c: './load.cjs?c' },
    eagerAdd,
  ),
  // Parent shares the same import of price in both runtimes. Entry b also
  // needs a public price factory, which must keep its private cycle intact.
  copies('boundary', {
    a: './load.cjs?a',
    b: ['./load.cjs?b', './require-price.cjs'],
  }),
  // The very same parent -> price dependency is internal in a and external
  // in b. Redirecting both to the public factory would break a.
  copies(
    'local',
    { a: './use-parent?a', b: ['./use-parent?b', './require-price.cjs'] },
    {},
    { a: [...withParent, 'use-parent.js'], b: cycle },
  ),
  copies(
    'forward',
    { a: './use-parent?a', b: ['./use-parent?b', './require-price.cjs'] },
    { './parent$': './forward.js' },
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
  // A reaches tax through price before its direct import. Both IDs must
  // resolve to the same local member even though B exposes a tax factory.
  copies(
    'alias',
    { a: './both', b: './require.cjs' },
    {},
    { a: ['add.js', 'both.js', 'price.js', 'tax.js'], b: cycle },
  ),
  // Both copies of parent can host the same group in the shared runtime.
  copies('pair', {
    a: { import: './load.cjs?a', runtime: 'common' },
    b: { import: './load.cjs?b', runtime: 'common' },
    c: './require.cjs',
  }),
]);
