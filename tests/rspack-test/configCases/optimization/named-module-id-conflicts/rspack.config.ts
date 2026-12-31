import { defineConfig } from '@rspack/cli';

export default defineConfig({
  optimization: {
    moduleIds: 'named',
    concatenateModules: false,
  },
  resolve: { alias: { ignored: false } },
  externals: [
    ({ request, dependencyType }, callback) => {
      if (request === 'shared') {
        return callback(undefined, `var ${JSON.stringify(dependencyType)}`);
      }
      callback();
    },
  ],
});
