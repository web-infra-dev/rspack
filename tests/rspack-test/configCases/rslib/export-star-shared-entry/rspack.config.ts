import { defineConfig } from '@rspack/cli';
import { type Configuration, rspack } from '@rspack/core';

const {
  CopyRspackPlugin,
  experiments: { RslibPlugin },
} = rspack;

const createModernModuleConfig = (
  dir: string,
  entry: Configuration['entry'],
  concatenateModules = false,
  externals: Configuration['externals'] = [/^external-pkg(?:-2)?$/],
): Configuration => ({
  mode: 'production',
  entry,
  externals,
  externalsType: 'modern-module',
  output: {
    filename: `${dir}/[name].mjs`,
    chunkFilename: `${dir}/[name].mjs`,
    module: true,
    chunkFormat: false,
    chunkLoading: 'import',
    library: {
      type: 'modern-module',
    },
  },
  optimization: {
    chunkIds: 'compact-hashed',
    moduleIds: 'named',
    minimize: false,
    concatenateModules,
    avoidEntryIife: true,
    sideEffects: true,
    splitChunks: {
      chunks: 'async',
      minSize: 0,
    },
    runtimeChunk: {
      name: `${dir}/rslib-runtime`,
    },
  },
  plugins: [new RslibPlugin({ interceptApiPlugin: true })],
});

const sideEffectExternals = {
  'other-pkg': '../fixtures/other-pkg.mjs',
  'side-effect-pkg': '../fixtures/side-effect-pkg.mjs',
};

const liveExternals = {
  'live-pkg': '../fixtures/live-pkg.mjs',
};

export default defineConfig([
  // 0: Extracted shared entry (#18430 repro) with concatenateModules: false
  createModernModuleConfig(
    'extracted-false',
    {
      index: './src/index.js',
      b: './src/b.js',
      c: './src/c.js',
    },
    false,
  ),
  // 1: Extracted shared entry (#18430 repro) with concatenateModules: true
  createModernModuleConfig(
    'extracted-true',
    {
      index: './src/index.js',
      b: './src/b.js',
      c: './src/c.js',
    },
    true,
  ),
  // 2: Non-extracted single entry (must not duplicate export *)
  createModernModuleConfig('single', {
    index: './src/index.js',
  }),
  // 3: Wrapped (decl_modules) extracted entry with multiple external star re-exports
  createModernModuleConfig('wrapped', {
    wrapped: './src/wrapped.js',
    consumer: './src/wrapped-consumer.js',
  }),
  // 4: Transitive export * through another entry module
  createModernModuleConfig('transitive', {
    a: './src/transitive-a.js',
    b: './src/transitive-b.js',
  }),
  // 5: Two entrypoints pointing to the same entry module
  createModernModuleConfig('shared-entry-module', {
    dupA: './src/index.js',
    dupB: './src/index.js',
  }),
  // 6: Side-effectful export * with `import "other"` before it (concatenateModules: false)
  createModernModuleConfig(
    'side-effect-false',
    {
      index: './src/side-effect-index.js',
      b: './src/side-effect-b.js',
      c: './src/side-effect-c.js',
    },
    false,
    sideEffectExternals,
  ),
  // 7: Side-effectful export * with `import "other"` before it (concatenateModules: true)
  createModernModuleConfig(
    'side-effect-true',
    {
      index: './src/side-effect-index.js',
      b: './src/side-effect-b.js',
      c: './src/side-effect-c.js',
    },
    true,
    sideEffectExternals,
  ),
  // 8: library.type: "module" + externalsType: "module" with consumer doing `import * as ns`
  {
    mode: 'production',
    entry: {
      a: './src/module-lib-a.js',
      b: './src/module-lib-b.js',
    },
    externals: liveExternals,
    externalsType: 'module',
    output: {
      filename: 'module-lib/[name].mjs',
      chunkFilename: 'module-lib/[name].mjs',
      module: true,
      library: {
        type: 'module',
      },
    },
    optimization: {
      minimize: false,
    },
    plugins: [new RslibPlugin({ interceptApiPlugin: true })],
  },
  // 9: modern-module live bindings with consumer importing named export (concatenateModules: false)
  createModernModuleConfig(
    'live-false',
    {
      a: './src/live-a.js',
      b: './src/live-b.js',
    },
    false,
    liveExternals,
  ),
  // 10: modern-module live bindings with consumer importing named export (concatenateModules: true)
  createModernModuleConfig(
    'live-true',
    {
      a: './src/live-a.js',
      b: './src/live-b.js',
    },
    true,
    liveExternals,
  ),
  // 11: Verification entry
  {
    entry: './verify.js',
    target: 'node',
    node: {
      __filename: false,
      __dirname: false,
    },
    plugins: [
      new CopyRspackPlugin({
        patterns: [{ from: 'fixtures', to: 'fixtures' }],
      }),
    ],
  },
]);
