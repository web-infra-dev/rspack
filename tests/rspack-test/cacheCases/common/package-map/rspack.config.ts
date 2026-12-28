import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const packageMap = path.join(import.meta.dirname, 'package-map.json');

export default defineConfig({
  context: import.meta.dirname,
  cache: {
    type: 'persistent',
  },
  resolve: { packageMap },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('PackageMapTest', ({ compilation }) => {
          expect(compilation.fileDependencies.has(packageMap)).toBe(true);
        });
      },
    }),
  ],
});
