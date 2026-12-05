import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const unused = path.resolve(import.meta.dirname, 'unused.js');

export default defineConfig({
  mode: 'development',
  devtool: false,
  optimization: {
    sideEffects: true,
    concatenateModules: false,
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap('Test', (stats) => {
        const built = [...stats.compilation.modules].map((module) =>
          module.nameForCondition(),
        );
        expect(built).not.toContain(unused);
      });
    }),
  ],
});
