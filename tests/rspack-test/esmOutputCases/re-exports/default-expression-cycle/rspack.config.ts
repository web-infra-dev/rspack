import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    peer: './peer.js',
    inline: './inline.js',
    property: './property.js',
    propertyPeer: './property-peer.js',
  },
  externals: {
    'property-entry': 'module ./property.mjs',
    'property-peer': 'module ./propertyPeer.mjs',
    peer: 'module ./peer.mjs',
    entry: 'module ./main.mjs',
    self: 'module ./inline.mjs',
  },
  output: { environment: { const: false } },
});
