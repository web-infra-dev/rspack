const { container, DefinePlugin, sharing } = require('@rspack/core');

const cases = [
  {
    name: 'provider-only',
    provider: true,
    providerLayer: 'server',
    scopes: ['first', 'second'],
  },
  {
    name: 'consumer-only',
    consumer: true,
    consumerLayer: 'server',
    scopes: [],
  },
  {
    name: 'layered-consumer-plain-provider',
    provider: true,
    consumer: true,
    consumerLayer: 'server',
    scopes: ['first', 'second'],
  },
  { name: 'unlayered-provider', provider: true },
  { name: 'issuer-layer-only', consumer: true, issuerLayer: 'server' },
  {
    name: 'unused-layer-configurations',
    consumerLayer: 'server',
    unusedProvider: true,
  },
];

function sharedProvider(name, layer, paired) {
  return {
    name: `${name}-provider`,
    target: 'async-node',
    entry: {},
    experiments: { layers: true },
    output: {
      uniqueName: `${name}-provider`,
      filename: `${name}-provider/[name].js`,
      chunkFilename: `${name}-provider/[id].js`,
    },
    plugins: [
      new container.ModuleFederationPlugin({
        name: `${name.replaceAll('-', '_')}_provider`,
        filename: `${name}-provider.js`,
        library: { type: 'commonjs-module' },
        shareStrategy: 'loaded-first',
        // The layered provider must register additional scopes through the
        // compiled record. The unlayered control retains its legacy contract.
        shareScope: paired ? 'container' : ['second', 'first', 'second'],
        implementation: paired
          ? require.resolve('@module-federation/runtime-tools-layers')
          : undefined,
        exposes: { './inspect': './inspect.js' },
      }),
      new sharing.ProvideSharedPlugin({
        enhanced: true,
        provides: {
          './first.js': {
            shareKey: 'shared-value',
            shareScope: 'first',
            version: '9.0.0',
            layer,
          },
          './second.js': {
            shareKey: 'shared-value',
            shareScope: 'second',
            version: '1.0.0',
            layer,
          },
        },
      }),
    ],
  };
}

module.exports = cases.flatMap(
  ({
    name,
    provider,
    providerLayer,
    consumer,
    consumerLayer,
    issuerLayer,
    unusedProvider,
    scopes,
  }) => [
    ...(consumer
      ? [sharedProvider(name, consumerLayer, scopes !== undefined)]
      : []),
    {
      name,
      target: 'async-node',
      entry: './index.js',
      experiments: { layers: true },
      module: {
        rules: [
          ...(providerLayer
            ? [{ test: /provider\.js$/, layer: providerLayer }]
            : []),
          ...(issuerLayer ? [{ test: /index\.js$/, layer: issuerLayer }] : []),
        ],
      },
      output: {
        uniqueName: name,
        filename: `${name}.js`,
        chunkFilename: `${name}/[id].js`,
      },
      plugins: [
        new DefinePlugin({
          __PROVIDER__: JSON.stringify(!!provider),
          __CONSUMER__: JSON.stringify(!!consumer),
          __DECLARED_SCOPES__: JSON.stringify(scopes) ?? 'undefined',
          __PROVIDER_LAYER__: JSON.stringify(providerLayer) ?? 'undefined',
          __CONSUMER_LAYER__: JSON.stringify(consumerLayer) ?? 'undefined',
        }),
        new container.ModuleFederationPlugin({
          name: name.replaceAll('-', '_'),
          filename: `${name}-remote.js`,
          library: { type: 'commonjs-module' },
          shareStrategy: 'loaded-first',
          implementation:
            scopes === undefined
              ? undefined
              : require.resolve('@module-federation/runtime-tools-layers'),
          exposes: { './provider': './provider.js' },
          remoteType: 'commonjs-module',
          remotes: {
            remote: {
              external:
                'promise Promise.resolve({ init() {}, get() { return () => 42; } })',
              shareScope: 'external-only',
            },
            ...(consumer
              ? {
                  sharedProvider: {
                    external: `./${name}-provider.js`,
                    shareScope: ['second', 'first', 'second'],
                  },
                }
              : {}),
          },
        }),
        new sharing.ProvideSharedPlugin({
          enhanced: true,
          provides: provider
            ? {
                './provider.js': {
                  shareKey: 'provider',
                  shareScope: ['second', 'first', 'second'],
                  version: '1.0.0',
                  layer: providerLayer,
                },
              }
            : unusedProvider
              ? {
                  'never-imported': {
                    shareKey: 'unused',
                    layer: 'server',
                    version: '1.0.0',
                  },
                }
              : {},
        }),
        new sharing.ConsumeSharedPlugin({
          enhanced: true,
          consumes: {
            'shared-value': {
              import: false,
              requiredVersion: false,
              shareScope: ['second', 'first', 'second'],
              layer: consumerLayer,
              issuerLayer,
            },
          },
        }),
      ],
    },
  ],
);
