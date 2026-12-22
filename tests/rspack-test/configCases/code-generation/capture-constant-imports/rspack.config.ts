import { defineConfig } from '@rspack/cli';

export default [
  { concatenateModules: false, mangleExports: false as const },
  { concatenateModules: true, mangleExports: false as const },
  { concatenateModules: false, mangleExports: 'size' as const },
  { concatenateModules: true, mangleExports: 'size' as const },
].map((optimization, index) =>
  defineConfig({
    mode: 'production',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: {
      filename: `bundle${index}.js`,
      chunkFilename: `[name].bundle${index}.js`,
    },
    optimization: {
      ...optimization,
      minimize: false,
      inlineExports: false,
      moduleIds: 'named',
    },
  }),
);
