import { defineConfig } from '@rspack/cli';
import { CircularCheckRspackPlugin, sharing } from '@rspack/core';

const common = defineConfig({
  mode: 'production',
  target: 'node',
  entry: ['./index.js', './create-require.js'],
  // A cached error is rethrown, but the exports can still be read during initialization.
  output: { strictModuleErrorHandling: true },
  module: { parser: { javascript: { createRequire: true } } },
  optimization: {
    concatenateModules: true,
    inlineExports: false,
    mangleExports: false,
    minimize: true,
  },
});

function consume(importPath: string | false) {
  return new sharing.ConsumeSharedPlugin({
    consumes: {
      'shared-back': {
        import: importPath,
        eager: true,
        requiredVersion: false,
      },
    },
  });
}

export default defineConfig([
  {
    ...common,
    // Generated modules affect export timing without adding source diagnostics.
    plugins: [new CircularCheckRspackPlugin(), consume('./shared-back.js')],
  },
  {
    ...common,
    // Neither an ID-only edge nor a runtime-selected provider closes a static cycle.
    resolve: { alias: { './back.cjs': './cache.cjs' } },
    plugins: [
      consume(false),
      new sharing.ProvideSharedPlugin({
        provides: {
          './shared-back.js': {
            shareKey: 'shared-back',
            version: '1.0.0',
            eager: true,
          },
        },
      }),
    ],
  },
  {
    ...common,
    // Reading the imported initial value already forces getters with concatenation.
    // Ordinary ESM needs the parser to record both assignments.
    entry: './create-require.js',
    optimization: { ...common.optimization, concatenateModules: false },
  },
]);
