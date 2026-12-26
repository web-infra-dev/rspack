import { defineConfig } from '@rspack/cli';

export default defineConfig([
  { mode: 'production', entry: './index.mjs' },
  { mode: 'development', entry: './index.mjs' },
]);
