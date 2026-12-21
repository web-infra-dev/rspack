import binding from '@rspack/binding';

import { create } from './base';

export interface CssChunkingPluginOptions {
  strict?: boolean;
  minSize?: number;
  maxSize?: number;
  /**
   * This plugin is intended to be generic, but currently requires some special handling for Next.js.
   * A `next` option has been added to accommodate this.
   * In the future, once the design of CssChunkingPlugin becomes more stable, this option may be removed.
   */
  nextjs?: boolean;
}

export const CssChunkingPlugin = create(
  binding.BuiltinPluginName.CssChunkingPlugin,
  function (
    options: CssChunkingPluginOptions = {},
  ): binding.RawCssChunkingPluginOptions {
    if (options.nextjs) {
      return {
        strict: options.strict,
        minSize: options.minSize,
        maxSize: options.maxSize,
        exclude: /^pages\//,
      };
    }
    const removeCssSizeTypes = () => {
      const { splitChunks } = this.options.optimization;
      const types = splitChunks && splitChunks.defaultSizeTypes;
      if (!types) {
        return;
      }

      for (let i = types.length - 1; i >= 0; i--) {
        if (types[i] === 'css' || types[i] === 'css/mini-extract') {
          types.splice(i, 1);
        }
      }
    };

    // SplitChunks may already hold this array when applied after rspack() returns.
    removeCssSizeTypes();

    const { splitChunks } = this.options.optimization;
    const cacheGroups = splitChunks && splitChunks.cacheGroups;
    // Check before defaults are applied so explicit cache groups stay untouched.
    const useDefaultVendors =
      cacheGroups && cacheGroups.defaultVendors === undefined;
    this.hooks.afterEnvironment.tap('CssChunkingPlugin', () => {
      // Filter again after '...' expands and CssExtractRspackPlugin adds its type.
      removeCssSizeTypes();
      // Extracting vendor CSS from an ordered chunk can reverse the cascade.
      if (useDefaultVendors && cacheGroups.defaultVendors) {
        cacheGroups.defaultVendors.type ??= /^(?!css(?:$|\/))/;
      }
    });
    return options;
  },
);
