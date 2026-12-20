import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    alias: './alias.js',
    peer: './peer.js',
    inline: './inline.js',
    namespace: './namespace.js',
    namespacePeer: './namespace-peer.js',
    property: './property.js',
    propertyPeer: './property-peer.js',
  },
  externals: {
    'namespace-entry': 'module ./namespace.mjs',
    'namespace-peer': 'module ./namespacePeer.mjs',
    'property-entry': 'module ./property.mjs',
    'property-peer': 'module ./propertyPeer.mjs',
    peer: 'module ./peer.mjs',
    entry: 'module ./main.mjs',
    self: 'module ./inline.mjs',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        source: { test: /source\.js$/, name: 'source', enforce: true },
      },
    },
  },
  output: { environment: { const: false } },
});
