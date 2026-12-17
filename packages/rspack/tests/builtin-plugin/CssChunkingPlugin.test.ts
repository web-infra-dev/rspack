import { promisify } from 'node:util';
import { type Compiler, rspack } from '@rspack/core';
import { expect, it } from 'rstack/test';

const { CssChunkingPlugin } = rspack.experiments;

it.each([
  {
    plugins: [new rspack.CssExtractRspackPlugin(), new CssChunkingPlugin()],
    defaultSizeTypes: undefined,
    expected: ['javascript', 'unknown'],
  },
  {
    plugins: [new CssChunkingPlugin(), new rspack.CssExtractRspackPlugin()],
    defaultSizeTypes: ['...', 'custom'],
    expected: ['javascript', 'unknown', 'custom'],
  },
  {
    plugins: [new CssChunkingPlugin()],
    defaultSizeTypes: ['css', 'javascript', 'custom'],
    expected: ['javascript', 'custom'],
  },
  {
    plugins: [new CssChunkingPlugin()],
    defaultSizeTypes: ['javascript', 'custom'],
    expected: ['javascript', 'custom'],
  },
])(
  'only removes CSS from defaultSizeTypes ($defaultSizeTypes)',
  async ({ plugins, defaultSizeTypes, expected }) => {
    const compiler = rspack({
      plugins,
      optimization: { splitChunks: { defaultSizeTypes } },
    });
    const { splitChunks } = compiler.options.optimization;
    await promisify(compiler.close.bind(compiler))();
    expect(splitChunks && splitChunks.defaultSizeTypes).toEqual(expected);
  },
);

it('removes CSS in place when applied after compiler creation', async () => {
  const compiler = rspack({
    optimization: {
      splitChunks: {
        defaultSizeTypes: ['javascript', 'css', 'css/mini-extract'],
      },
    },
  });
  const { splitChunks } = compiler.options.optimization;
  const sizeTypes = splitChunks && splitChunks.defaultSizeTypes;

  new CssChunkingPlugin().apply(compiler);
  await promisify(compiler.close.bind(compiler))();

  expect(sizeTypes).toEqual(['javascript']);
});

it('excludes only CSS types from the built-in defaultVendors group', async () => {
  const compiler = rspack({ plugins: [new CssChunkingPlugin()] });
  const { splitChunks } = compiler.options.optimization;
  const vendors = splitChunks && splitChunks.cacheGroups?.defaultVendors;
  await promisify(compiler.close.bind(compiler))();

  const type = (vendors && vendors.type) as RegExp;
  expect(type).toBeInstanceOf(RegExp);
  for (const css of [
    'css',
    'css/auto',
    'css/global',
    'css/module',
    'css/mini-extract',
  ]) {
    expect(css).not.toMatch(type);
  }
  expect('javascript/auto').toMatch(type);
  expect('asset/resource').toMatch(type);
});

it.each([false as const, { test: /vendor/ }, { type: 'css' }])(
  'preserves an explicit defaultVendors group (%j)',
  async (defaultVendors) => {
    const compiler = rspack({
      plugins: [new CssChunkingPlugin()],
      optimization: {
        splitChunks: {
          cacheGroups: {
            defaultVendors: defaultVendors && { ...defaultVendors },
          },
        },
      },
    });
    const { splitChunks } = compiler.options.optimization;
    await promisify(compiler.close.bind(compiler))();
    expect(splitChunks && splitChunks.cacheGroups?.defaultVendors).toEqual(
      defaultVendors,
    );
  },
);

it('preserves defaultVendors configured by a later plugin', async () => {
  const defaultVendors = {
    test: /node_modules.*\.css$/,
    enforce: true,
    name: 'styles',
  };
  const compiler = rspack({
    plugins: [
      new CssChunkingPlugin(),
      {
        apply(compiler: Compiler) {
          const { splitChunks } = compiler.options.optimization;
          if (splitChunks && splitChunks.cacheGroups) {
            splitChunks.cacheGroups.defaultVendors = { ...defaultVendors };
          }
        },
      },
    ],
  });
  const { splitChunks } = compiler.options.optimization;
  await promisify(compiler.close.bind(compiler))();
  expect(splitChunks && splitChunks.cacheGroups?.defaultVendors).toEqual(
    defaultVendors,
  );
});
