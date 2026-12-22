import { defineConfig } from '@rspack/cli';

export default defineConfig({
  devtool: 'eval',
  output: {
    devtoolModuleFilenameTemplate: 'webpack:///café.js',
  },
});
