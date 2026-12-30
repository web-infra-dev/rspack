import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: {
    'fs-promises': ['module fs', 'promises'],
    'fs-constants': ['module fs', 'constants'],
    'virtual-path': 'module node:path',
  },
  optimization: {
    mangleExports: 'size',
    splitChunks: {
      cacheGroups: {
        shared: {
          test: (module) => /dep\.js$|^external /.test(module.identifier()),
          name: 'shared',
          enforce: true,
        },
      },
    },
  },
});
