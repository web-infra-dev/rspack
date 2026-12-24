import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class Plugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;

    compiler.hooks.finishMake.tap('PLUGIN', (compilation) => {
      const moduleOf = (name: string) =>
        [...compilation.modules].find(
          (m) => m instanceof NormalModule && m.resource?.endsWith(name),
        );

      const one = moduleOf('lib.js')!.buildInfo;
      expect(Object.hasOwn(one, 'dropMe')).toBe(false);
      expect(one.keep).toBe('kept');
      expect(one.added).toBe('added');

      const all = moduleOf('lib2.js')!.buildInfo;
      expect(Object.hasOwn(all, 'onlyKey')).toBe(false);

      const four = moduleOf('lib4.js')!.buildInfo;
      expect(Object.hasOwn(four, 'dropOnMain')).toBe(false);
      expect(four.keep).toBe('kept');
      expect(four.addedOnMain).toBe('yes');
      expect(four.verified).toBe(true);
    });
  }
}

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /lib\.js/,
        use: [
          { loader: './worker-delete-loader.mjs', parallel: true, options: {} },
          { loader: './seed-loader.mjs' },
        ],
      },
      {
        test: /lib2\.js/,
        use: [
          {
            loader: './worker-delete-all-loader.mjs',
            parallel: true,
            options: {},
          },
          { loader: './seed-single-loader.mjs' },
        ],
      },
      {
        test: /lib4\.js/,
        use: [
          {
            loader: './worker-verify-delete-loader.mjs',
            parallel: true,
            options: {},
          },
          { loader: './main-delete-loader.mjs' },
          {
            loader: './worker-seed-loader.mjs',
            parallel: true,
            options: {},
          },
        ],
      },
    ],
  },
  plugins: [new Plugin()],
});
