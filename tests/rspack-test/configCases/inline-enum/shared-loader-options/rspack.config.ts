import { defineConfig } from '@rspack/cli';

// The same options object is used by two rules, so it is normalized twice.
const swcOptions = {
  detectSyntax: 'auto',
  jsc: {
    target: 'esnext',
  },
  collectTypeScriptInfo: {
    exportedEnum: true,
  },
} as const;

export default defineConfig({
  externals: {
    fs: 'node-commonjs fs',
  },
  resolve: {
    extensions: ['.ts', '...'],
  },
  module: {
    rules: [
      {
        test: /\.tsx$/,
        loader: 'builtin:swc-loader',
        options: swcOptions,
      },
      {
        test: /\.ts$/,
        loader: 'builtin:swc-loader',
        options: swcOptions,
      },
    ],
  },
  optimization: {
    moduleIds: 'named',
    concatenateModules: false,
    inlineExports: true,
  },
});
