import { defineConfig } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';

class TestPlugin {
  apply(compiler: Compiler) {
    compiler.hooks.thisCompilation.tap('Test', (compilation) => {
      const { RawSource } = compiler.webpack.sources;
      let sawEmpty = false;
      rspack.optimize.RealContentHashPlugin.getCompilationHooks(
        compilation,
      ).updateHash.tap('Test', (_, hash) => {
        if (hash === '') {
          sawEmpty = true;
          return '';
        }
        if (hash === 'b') return 'c';
        if (hash === 'aa') return 'aa';
      });

      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
        },
        () => {
          compilation.emitAsset('empty.txt', new RawSource('b'), {
            contenthash: [''],
          });
          // The failed "aa" prefix still allows the "b" suffix to match.
          // Reporting an empty match first would introduce a dependency cycle.
          compilation.emitAsset('literal.b.txt', new RawSource('ab'), {
            contenthash: 'b',
          });
          compilation.emitAsset('prefix.aa.txt', new RawSource('aa'), {
            contenthash: 'aa',
          });
        },
      );

      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
        },
        () => {
          expect(sawEmpty).toBe(true);
          expect(compilation.getAsset('empty.txt')?.source.source()).toBe('c');
          expect(compilation.getAsset('literal.c.txt')?.source.source()).toBe(
            'ac',
          );
        },
      );
    });
  }
}

export default defineConfig({
  mode: 'production',
  entry: {},
  devtool: false,
  optimization: { minimize: false, realContentHash: true },
  plugins: [new TestPlugin()],
});
