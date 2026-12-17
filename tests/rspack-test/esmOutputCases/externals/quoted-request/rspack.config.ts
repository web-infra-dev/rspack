import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: {
    quoted: 'module pkg"quoted',
  },
});
