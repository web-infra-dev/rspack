const assert = require('node:assert/strict');
const rspack = require('@rspack/core');

const federationRuntimePattern = /\.federation\.instance\s*=/;

module.exports = {
  mode: 'development',
  target: 'async-node',
  devtool: false,
  entry: {
    local: './local.js',
    'consume-fallback': './consume-fallback.js',
    'consume-no-fallback': './consume-no-fallback.js',
    'consume-singleton': './consume-singleton.js',
    'direct-runtime': './direct-runtime.js',
    'direct-runtime-alias': './direct-runtime-alias.js',
    'direct-runtime-core': './direct-runtime-core.js',
    'direct-enhanced-runtime': './direct-enhanced-runtime.js',
    'direct-enhanced-alias': './direct-enhanced-alias.js',
    'direct-bundler-runtime': './direct-bundler-runtime.js',
    'worker-host': './worker-host.js',
  },
  output: {
    filename: '[name].js',
    chunkFilename: '[id].js',
    uniqueName: 'remove-unused-runtime-detection',
  },
  optimization: {
    minimize: false,
    concatenateModules: false,
    runtimeChunk: false,
  },
  resolve: {
    alias: {
      'aliased-mf-runtime': '@module-federation/runtime',
      'aliased-enhanced-runtime': '@module-federation/enhanced/runtime',
    },
  },
  plugins: [
    new rspack.container.ModuleFederationPlugin({
      name: 'detection_host',
      removeUnusedRuntime: true,
      runtimePlugins: [require.resolve('./runtime-plugin.js')],
      remotes: {
        unused:
          "promise Promise.resolve({ get: () => Promise.resolve(() => 'unused'), init: () => {} })",
      },
      shared: {
        'shared-fallback': {
          import: './shared-fallback.js',
          version: '1.0.0',
          requiredVersion: false,
        },
        'shared-singleton': {
          import: './shared-singleton.js',
          singleton: true,
          version: '1.0.0',
          requiredVersion: false,
        },
        'shared-no-fallback': {
          import: false,
          version: '1.0.0',
          requiredVersion: false,
        },
      },
    }),
    {
      apply(compiler) {
        compiler.hooks.thisCompilation.tap(
          'CheckDetectionRules',
          (compilation) => {
            compilation.hooks.processAssets.tap(
              {
                name: 'CheckDetectionRules',
                stage: rspack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
              },
              () => {
                const expectedByEntry = {
                  local: false,
                  'consume-fallback': false,
                  'worker-host': false,
                  'consume-no-fallback': true,
                  'consume-singleton': true,
                  'direct-runtime': true,
                  'direct-runtime-alias': true,
                  'direct-runtime-core': true,
                  'direct-enhanced-runtime': true,
                  'direct-enhanced-alias': true,
                  'direct-bundler-runtime': true,
                };
                for (const [entry, expected] of Object.entries(
                  expectedByEntry,
                )) {
                  const source = String(
                    compilation.getAsset(`${entry}.js`).source.source(),
                  );
                  (expected ? assert.match : assert.doesNotMatch)(
                    source,
                    federationRuntimePattern,
                    `entry "${entry}" expected federation runtime = ${expected}`,
                  );
                }

                const expectedByWorker = {
                  'plain-worker': false,
                  'singleton-worker': false,
                  'no-fallback-worker': true,
                  'direct-runtime-worker': true,
                };
                for (const [workerName, expected] of Object.entries(
                  expectedByWorker,
                )) {
                  const chunk = [...compilation.chunks].find(
                    (c) => c.name === workerName,
                  );
                  assert(chunk, `worker chunk "${workerName}" should exist`);
                  const jsFile = [...chunk.files].find((f) =>
                    f.endsWith('.js'),
                  );
                  assert(jsFile, `worker chunk "${workerName}" should emit js`);
                  const source = String(
                    compilation.getAsset(jsFile).source.source(),
                  );
                  (expected ? assert.match : assert.doesNotMatch)(
                    source,
                    federationRuntimePattern,
                    `worker "${workerName}" expected federation runtime = ${expected}`,
                  );
                }
              },
            );
          },
        );
      },
    },
  ],
};
