import { defineConfig, definePlugin } from '@rspack/cli';

let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: true,
  devtool: 'eval',
  output: {
    devtoolModuleFilenameTemplate: 'probe://[short-identifier]',
  },
  optimization: {
    moduleIds: 'named',
  },
  module: {
    rules: [
      {
        test: /target\.js$/,
        use: ['./my-loader.cjs'],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap(
        'DeterministicUserRequestEvalDevToolWatch',
        (stats) => {
          const compilation = stats.compilation;
          const jsAsset = Object.entries(compilation.assets).find(([name]) =>
            name.endsWith('.js'),
          );
          expect(jsAsset).toBeDefined();
          const code = jsAsset![1].source().toString();

          const expectsPlain = step === 1 || step === 2;
          const expectedUrl = expectsPlain
            ? '//# sourceURL=probe://./target.js'
            : '//# sourceURL=probe://./my-loader.cjs!./target.js';
          const unexpectedUrl = expectsPlain
            ? '//# sourceURL=probe://./my-loader.cjs!./target.js'
            : '//# sourceURL=probe://./target.js';

          expect(code).toContain(expectedUrl);
          expect(code).not.toContain(unexpectedUrl);
          step++;
        },
      );
    }),
  ],
});
