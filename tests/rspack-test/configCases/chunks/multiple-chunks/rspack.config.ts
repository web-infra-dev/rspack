import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: './chunks',
  target: 'web',
  output: {
    filename: 'main.js',
    pathinfo: true,
    environment: { logicalAssignment: true },
  },
});
