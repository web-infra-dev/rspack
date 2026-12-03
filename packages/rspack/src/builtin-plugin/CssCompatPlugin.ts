import binding from '@rspack/binding';

import { create } from './base';

export interface CssCompatPluginOptions {
  ignoreOrder?: boolean;
}

export const CssCompatPlugin = create(
  binding.BuiltinPluginName.CssCompatPlugin,
  function (
    options: CssCompatPluginOptions = {},
  ): binding.RawCssCompatPluginOptions {
    return {
      ignoreOrder: options.ignoreOrder,
    };
  },
);
