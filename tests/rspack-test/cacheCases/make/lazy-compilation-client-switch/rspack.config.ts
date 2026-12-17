import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const clients = ['client-a.js', 'client-a.js', 'client-b.js'];
let step = 0;

export default defineConfig({
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.options.lazyCompilation = {
          entries: false,
          imports: true,
          client: path.join(compiler.context, clients[step++]),
        };
        rspack.lazyCompilationMiddleware(compiler);
      },
    }),
  ],
});
