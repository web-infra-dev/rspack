import { defineConfig } from '@rspack/cli';
import { type Compiler, DefinePlugin } from '@rspack/core';

// One options object shared by two compilers with different targets. Each
// compiler must derive its own default `jsc.target` without changing it.
const swcOptions = { jsc: {} };
const original = JSON.stringify(swcOptions);

const config = (esVersion: 5 | 2020, expectArrow: boolean) =>
  defineConfig({
    target: ['node', `es${esVersion}`],
    output: { filename: `bundle-es${esVersion}.js` },
    module: {
      rules: [
        {
          test: /lib\.js$/,
          loader: 'builtin:swc-loader',
          options: swcOptions,
        },
      ],
    },
    plugins: [
      new DefinePlugin({ EXPECT_ARROW: JSON.stringify(expectArrow) }),
      (compiler: Compiler) => {
        compiler.hooks.thisCompilation.tap('check', (compilation) => {
          compilation.hooks.finishModules.tap('check', () => {
            const current = JSON.stringify(swcOptions);
            if (current !== original) {
              compilation.errors.push(
                new Error(`swc-loader options were mutated: ${current}`),
              );
            }
          });
        });
      },
    ],
  });

export default [config(5, false), config(2020, true)];
