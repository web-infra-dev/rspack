const assert = require('node:assert/strict');
const rspack = require('@rspack/core');

const providerMarkerPattern = /provider-only-marker/;
const federationRuntimePattern =
  /\.federation\s*=|\.federation\.instance\s*=|prevStartup/;

function createConfig({
  name,
  mode,
  target,
  runtimeChunk,
  minimize,
  concatenateModules,
}) {
  return {
    name,
    mode,
    target,
    devtool: false,
    entry: {
      local: './local.js',
      remote: './remote.js',
    },
    output: {
      filename: `${name}/[name].js`,
      chunkFilename: `${name}/[name].js`,
      uniqueName: name,
    },
    optimization: {
      minimize,
      concatenateModules,
      runtimeChunk,
      splitChunks: {
        chunks: 'all',
        minSize: 0,
        cacheGroups: {
          common: {
            test: /common\.js$/,
            name: 'common',
            chunks: 'all',
            minChunks: 2,
            enforce: true,
          },
        },
      },
    },
    plugins: [
      new rspack.container.ModuleFederationPlugin({
        name: `matrix_${name.replaceAll('-', '_')}`,
        removeUnusedRuntime: true,
        remotes: {
          remote:
            "promise Promise.resolve({ get: () => Promise.resolve(() => 'remote-value'), init: () => {} })",
        },
        shared: {
          'shared-lib': {
            import: './shared.js',
            version: '1.0.0',
            requiredVersion: false,
          },
        },
      }),
      new rspack.sharing.ProvideSharedPlugin({
        enhanced: true,
        provides: {
          './provided.js': {
            shareKey: 'provider-only',
            version: '1.0.0',
            eager: true,
          },
        },
      }),
      {
        apply(compiler) {
          compiler.hooks.thisCompilation.tap(
            'CheckRemoveUnusedRuntimeMatrix',
            (compilation) => {
              compilation.hooks.processAssets.tap(
                {
                  name: 'CheckRemoveUnusedRuntimeMatrix',
                  stage: rspack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
                },
                () => {
                  const localSource = String(
                    compilation.getAsset(`${name}/local.js`).source.source(),
                  );
                  const commonSource = String(
                    compilation.getAsset(`${name}/common.js`).source.source(),
                  );
                  const remoteSource = String(
                    compilation.getAsset(`${name}/remote.js`).source.source(),
                  );

                  assert.doesNotMatch(
                    localSource,
                    providerMarkerPattern,
                    `${name}/local.js should not include provider-only module`,
                  );
                  assert.doesNotMatch(
                    commonSource,
                    providerMarkerPattern,
                    `${name}/common.js should not include provider-only module`,
                  );

                  if (runtimeChunk === 'multiple') {
                    const localRuntime = String(
                      compilation
                        .getAsset(`${name}/runtime~local.js`)
                        .source.source(),
                    );
                    const remoteRuntime = String(
                      compilation
                        .getAsset(`${name}/runtime~remote.js`)
                        .source.source(),
                    );

                    assert.doesNotMatch(
                      localRuntime,
                      providerMarkerPattern,
                      `${name}/runtime~local.js should not include provider-only module`,
                    );
                    assert.doesNotMatch(
                      localRuntime,
                      federationRuntimePattern,
                      `${name}/runtime~local.js should not include federation runtime`,
                    );
                    assert.doesNotMatch(
                      localSource,
                      federationRuntimePattern,
                      `${name}/local.js should not include federation runtime`,
                    );
                    assert.doesNotMatch(
                      commonSource,
                      federationRuntimePattern,
                      `${name}/common.js should not include federation runtime`,
                    );

                    const remoteCombined = remoteRuntime + remoteSource;
                    assert.match(
                      remoteCombined,
                      providerMarkerPattern,
                      `${name} remote runtime/entry should retain provider module`,
                    );
                    assert.match(
                      remoteCombined,
                      federationRuntimePattern,
                      `${name} remote runtime/entry should retain federation runtime`,
                    );
                  } else {
                    assert.doesNotMatch(
                      localSource,
                      federationRuntimePattern,
                      `${name}/local.js should not include federation runtime`,
                    );
                    assert.match(
                      remoteSource,
                      federationRuntimePattern,
                      `${name}/remote.js should retain federation runtime`,
                    );
                    assert.match(
                      remoteSource,
                      providerMarkerPattern,
                      `${name}/remote.js should retain provider module`,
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
}

module.exports = [
  createConfig({
    name: 'node-multiple-dev',
    mode: 'development',
    target: 'async-node',
    runtimeChunk: 'multiple',
    minimize: false,
    concatenateModules: false,
  }),
  createConfig({
    name: 'web-multiple-local',
    mode: 'development',
    target: 'web',
    runtimeChunk: 'multiple',
    minimize: false,
    concatenateModules: false,
  }),
  createConfig({
    name: 'web-multiple-remote',
    mode: 'development',
    target: 'web',
    runtimeChunk: 'multiple',
    minimize: false,
    concatenateModules: false,
  }),
  createConfig({
    name: 'node-prod-concat',
    mode: 'production',
    target: 'async-node',
    runtimeChunk: false,
    minimize: true,
    concatenateModules: true,
  }),
  createConfig({
    name: 'web-prod-local',
    mode: 'production',
    target: 'web',
    runtimeChunk: 'multiple',
    minimize: true,
    concatenateModules: true,
  }),
  createConfig({
    name: 'web-prod-remote',
    mode: 'production',
    target: 'web',
    runtimeChunk: 'multiple',
    minimize: true,
    concatenateModules: true,
  }),
];
