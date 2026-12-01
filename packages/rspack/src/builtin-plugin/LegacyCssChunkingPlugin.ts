import binding from '@rspack/binding';

import { create } from './base';

export interface LegacyCssChunkingPluginOptions {
  ignoreOrder?: boolean;
}

export const LegacyCssChunkingPlugin = create(
  binding.BuiltinPluginName.LegacyCssChunkingPlugin,
  function (
    options: LegacyCssChunkingPluginOptions = {},
  ): binding.RawLegacyCssChunkingPluginOptions {
    return {
      ignoreOrder: options.ignoreOrder,
    };
  },
);
