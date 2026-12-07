import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  module: {
    rules: [{ test: /\.css$/, type: 'css' }],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('create-link', (compilation) => {
          const hooks =
            compiler.rspack.RuntimePlugin.getCompilationHooks(compilation);
          hooks.createLink.tap(
            'create-link',
            (code) =>
              `${code}\nlink.setAttribute("data-loader-args", [hmr, fetchPriority].join(":"));`,
          );
        });
      },
    }),
  ],
});
