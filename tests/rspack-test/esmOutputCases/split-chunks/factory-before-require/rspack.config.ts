import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./reader.js', './provider.js'],
    reversed: ['./provider.js', './reader.js'],
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        reader: {
          test: /reader\.js$|(?:lib|initial)\.cjs$/,
          name: 'reader',
          enforce: true,
        },
        provider: {
          test: /provider\.js$|wrapper\.cjs$|\.json$/,
          name: 'provider',
          enforce: true,
        },
      },
    },
  },
});
