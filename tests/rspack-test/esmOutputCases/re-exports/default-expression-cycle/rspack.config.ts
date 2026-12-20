import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: './index.js', peer: './peer.js', inline: './inline.js' },
  externals: {
    peer: 'module ./peer.mjs',
    entry: 'module ./main.mjs',
    self: 'module ./inline.mjs',
  },
  output: { environment: { const: false } },
});
