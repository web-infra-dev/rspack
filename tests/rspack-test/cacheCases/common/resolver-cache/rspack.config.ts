import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

let buildIndex = 0;

export default defineConfig({
  mode: 'development',
  cache: {
    type: 'persistent',
    passes: {
      resolver: true,
      module: false,
      codeGeneration: false,
      devtool: false,
      loader: false,
      minimize: false,
    },
  },
  resolve: {
    extensions: ['.json', '.js'],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('ResolverCacheTest', ({ compilation }) => {
          const preferred = buildIndex === 2;
          expect(
            compilation.fileDependencies.has(
              path.join(
                compiler.context,
                preferred ? 'value.json' : 'value.js',
              ),
            ),
          ).toBe(true);
          expect(
            compilation.fileDependencies.has(
              path.join(compiler.context, 'package/package.json'),
            ),
          ).toBe(true);
          if (!preferred) {
            expect(
              compilation.missingDependencies.has(
                path.join(compiler.context, 'value.json'),
              ),
            ).toBe(true);
          }
          buildIndex++;
        });
      },
    }),
  ],
});
