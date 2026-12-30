import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./index.mjs', './publisher.mjs'],
    changed: './consumer.mjs?changed',
    restored: './consumer.mjs?restored',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /publisher\.mjs$/, enforce: true },
      },
    },
  },
});
