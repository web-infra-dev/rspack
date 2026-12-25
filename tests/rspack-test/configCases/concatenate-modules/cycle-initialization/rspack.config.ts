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

function entryCopies(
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
  // In b, requiring tax must preserve the price/add cycle during initialization.
  entryCopies('eager-add', { a: './a', b: './require-tax.cjs' }, eagerAdd),
  entryCopies(
    'shared-parent',
    {
      a: './import-price-and-tax',
      b: './require-parent.cjs?b',
      c: './require-parent.cjs?c',
    },
    eagerAdd,
  ),
  // Parent shares the same import of price in both runtimes. Entry b also
  // needs a public price factory, which must keep its private cycle intact.
  entryCopies('public-price', {
    a: './require-parent.cjs?a',
    b: ['./require-parent.cjs?b', './require-price.cjs'],
  }),
  // The very same parent -> price dependency is internal in a and external
  // in b. Redirecting both to the public factory would break a.
  entryCopies(
    'local-import',
    { a: './use-parent?a', b: ['./use-parent?b', './require-price.cjs'] },
    {},
    { a: [...withParent, 'use-parent.js'], b: cycle },
  ),
  entryCopies(
    'local-reexport',
    { a: './use-parent?a', b: ['./use-parent?b', './require-price.cjs'] },
    { './parent$': './reexport-price.js' },
  ),
  // The two require calls share a runtime, independent of the ESM entry.
  entryCopies('shared-tax', {
    a: './a',
    b: { import: './require-tax.cjs?b', runtime: 'other' },
    c: { import: './require-tax.cjs?c', runtime: 'other' },
  }),
  // Two importers keep parent public in a. Both copies of parent must
  // still absorb the cycle, while c enters it through tax.
  entryCopies(
    'multiple-importers',
    {
      a: ['./use-parent?left', './use-parent?right'],
      b: './require-parent.cjs',
      c: './require-tax.cjs',
    },
    {},
    { a: withParent, b: withParent, c: cycle },
  ),
  entryCopies(
    'lazy-add',
    { a: './a', b: './require-tax.cjs' },
    { './add$': './lazy-add.js' },
  ),
  // After the outer cycle splits, rate and fraction still call back into
  // the same group during initialization.
  entryCopies('nested-cycle', { main: ['./start', './reader'] }),
  // A reaches tax through price before its direct import. Both IDs must
  // resolve to the same local member even though B exposes a tax factory.
  entryCopies(
    'indirect-then-direct',
    { a: './import-price-and-tax', b: './require-tax.cjs' },
    {},
    {
      a: ['add.js', 'import-price-and-tax.js', 'price.js', 'tax.js'],
      b: cycle,
    },
  ),
  // Both copies of parent can host the same group in the shared runtime.
  entryCopies('shared-runtime-parent', {
    a: { import: './require-parent.cjs?a', runtime: 'common' },
    b: { import: './require-parent.cjs?b', runtime: 'common' },
    c: './require-tax.cjs',
  }),
]);
