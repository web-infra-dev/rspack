import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: './index.js', data: './data.js' },
  externals: {
    data: 'module ./data.mjs',
    quoted: 'module pkg"quoted',
  },
});
