import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  node: {
    __dirname: false,
    __filename: false,
  },
  devtool: 'source-map',
  output: {
    filename: 'bundle0.js?[contenthash]-[contenthash:8]',
    sourceMapFilename:
      '[file]-[contenthash].map?[contenthash]-[contenthash:6][query]',
  },
});
