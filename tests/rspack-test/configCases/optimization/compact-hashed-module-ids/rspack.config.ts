import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';
if (
  rspack.ids.CompatHashedModuleIdsPlugin !==
  rspack.ids.CompactHashedModuleIdsPlugin
) {
  throw new Error(
    'CompatHashedModuleIdsPlugin must alias CompactHashedModuleIdsPlugin',
  );
}

// The first four module identifiers hash to the same three-character prefix.
// Add enough distinct requests to exercise the short-prefix masks.
const queries = [
  1563,
  8446,
  9332,
  17287,
  ...Array.from({ length: 256 }, (_, i) => i),
];
const requests = queries.map((i) => `require("./a.js?${i}")`).join(',');

// Reserving the entry ID leaves a gap in the candidates' pre-order indices
// and forces the first dependency to skip its one-character prefix.
const reserveEntryId = definePlugin((compiler) => {
  compiler.hooks.compilation.tap('ReserveEntryId', (compilation) => {
    compilation.hooks.beforeModuleIds.tap('ReserveEntryId', (modules) => {
      for (const module of modules) {
        if (module.nameForCondition()?.endsWith('min-length.js')) {
          Object.assign(module, { id: 'q' });
        }
      }
    });
  });
});

export default defineConfig([
  {
    optimization: {
      moduleIds: 'compact-hashed',
    },
  },
  ...[
    { minLength: 1, reserve: false },
    { minLength: 2, reserve: false },
    { minLength: 1, reserve: true },
  ].map(({ minLength, reserve }) => ({
    entry: './min-length',
    optimization: { moduleIds: false as const },
    plugins: [
      ...(reserve ? [reserveEntryId] : []),
      new rspack.ids.CompactHashedModuleIdsPlugin({ minLength }),
      new rspack.experiments.VirtualModulesPlugin({
        'ids.js': `module.exports = { owner: module.id, reserve: ${reserve}, minLength: ${minLength}, ids: [${requests}] };`,
      }),
    ],
  })),
  {
    optimization: {
      moduleIds: 'compat-hashed',
    },
  },
]);
