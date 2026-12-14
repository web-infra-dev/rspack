import { defineConfig } from '@rspack/cli';

export default defineConfig({
  lazyCompilation: {
    entries: false,
    imports: true,
  },
  module: {
    rules: [{ test: /[\\/]barrels[\\/][abc]\.js$/, sideEffects: false }],
  },
});
