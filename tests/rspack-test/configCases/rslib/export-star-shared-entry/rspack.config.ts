import { defineConfig } from '@rspack/cli';
import { type Configuration, rspack } from '@rspack/core';

const {
  experiments: { RslibPlugin },
} = rspack;

const createModernModuleConfig = (
  dir: string,
  entry: Configuration['entry'],
  concatenateModules = false,
): Configuration => ({
  mode: 'production',
  entry,
  externals: [/^external-pkg(?:-2)?$/],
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
  // 6: Verification entry
  {
    entry: './verify.js',
    target: 'node',
    node: {
      __filename: false,
      __dirname: false,
    },
  },
]);
