import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [
      {
        test: /index\.js$/,
        type: 'javascript/dynamic',
      },
    ],
  },
});
