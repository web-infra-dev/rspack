import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: {
    asyncChunks: false,
  },
  node: {
    __dirname: false,
  },
});
