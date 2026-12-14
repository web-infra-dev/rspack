import { promisify } from 'node:util';
import { rspack } from '@rspack/core';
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
