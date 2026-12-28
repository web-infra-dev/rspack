import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: true,
  optimization: {
    moduleIds: 'named',
  },
  module: {
    rules: [
      {
        test: /target\.js$/,
        use: ['./my-loader.cjs'],
      },
      {
        test: /imported\.js$/,
        use: ['./error-loader.cjs'],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap(
        'DeterministicUserRequestImportModuleErrorWatch',
        (stats) => {
          const compilation = stats.compilation;
          const targetPath = path.join(compiler.context, 'target.js');
          const loaderPath = path.join(compiler.context, 'my-loader.cjs');
          const targetModule = [...compilation.modules].find(
            (m): m is NormalModule =>
              m instanceof NormalModule && m.resource === targetPath,
          )!;
          expect(targetModule).toBeDefined();

          const expectedUserRequest =
            step === 1 ? targetPath : `${loaderPath}!${targetPath}`;
          const expectedModuleId =
            step === 1 ? './target.js' : './my-loader.cjs!./target.js';

          expect(targetModule.userRequest).toBe(expectedUserRequest);
          expect(targetModule.readableIdentifier()).toBe(expectedModuleId);
          expect(compilation.chunkGraph.getModuleId(targetModule)).toBe(
            expectedModuleId,
          );
          expect(stats.hasErrors()).toBe(true);
          expect(
            stats
              .toJson({ errors: true })
              .errors?.some((err) => err.message.includes('oops')),
          ).toBe(true);
          step++;
        },
      );
    }),
  ],
});
