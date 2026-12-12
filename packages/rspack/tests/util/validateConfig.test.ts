import { describe, expect, it } from 'rstack/test';
import type { Configuration } from '../../src/config/types';
import { validateRspackConfig } from '../../src/util/validateConfig';

describe('validateRspackConfig', () => {
  it('accepts false, eval and source map modifiers in devtool arrays', () => {
    expect(() =>
      validateRspackConfig({
        devtool: [
          { type: 'all', use: false },
          { type: 'javascript', use: 'eval' },
          {
            type: 'css',
            use: 'hidden-nosources-cheap-module-source-map-debugids',
          },
        ],
      }),
    ).not.toThrow();
  });

  it.each([
    [null, 'type'],
    [{ type: 'image', use: 'source-map' }, 'type'],
    [{ type: 'css' }, 'use'],
    [{ type: 'css', use: true }, 'use'],
    [{ type: 'css', use: 'cheap-hidden-source-map' }, 'use'],
  ])('reports the invalid devtool entry %j', (entry, property) => {
    const devtool = [
      { type: 'javascript', use: 'source-map' },
      entry,
    ] as Configuration['devtool'];
    expect(() => validateRspackConfig({ devtool })).toThrow(
      `"devtool[1].${property}"`,
    );
  });

  it('should allow string[] external item values when output.library.type is umd', () => {
    expect(() =>
      validateRspackConfig({
        output: {
          library: {
            type: 'umd',
          },
        },
        externals: {
          subtract: ['./math', 'subtract'],
        },
      }),
    ).not.toThrow();

    expect(() =>
      validateRspackConfig({
        output: {
          library: {
            type: 'umd',
          },
        },
        externalsType: 'umd',
        externals: {
          byLayer: {
            ssr: {
              subtract: ['./math', 'subtract'],
            },
          },
        },
      }),
    ).not.toThrow();
  });

  it('should still reject incomplete UMD external objects', () => {
    expect(() =>
      validateRspackConfig({
        output: {
          library: {
            type: 'umd',
          },
        },
        externals: {
          lodash: {
            root: '_',
            commonjs: 'lodash',
            commonjs2: 'lodash',
          } as any,
        },
      }),
    ).toThrow(
      /External object must have "root", "commonjs", "commonjs2", "amd" properties/,
    );
  });
});
