const fs = require('fs');
const os = require('os');
const path = require('path');
const { rspack } = require('@rspack/core');

/** @type {import("@rspack/core").Configuration} */
module.exports = {
  target: 'node',
  plugins: [
    new rspack.experiments.RustNativePlugin({
      entries: { greeter: './crate/Cargo.toml' },
      release: false,
      targetDir: path.join(os.tmpdir(), 'rspack-test-rust-native-entry'),
    }),
    {
      apply(compiler) {
        compiler.hooks.done.tap('test case', (stats) => {
          const dependencies = [...stats.compilation.fileDependencies];
          for (const file of [
            'Cargo.toml',
            'Cargo.lock',
            'src/main.rs',
            'src/greeting.rs',
          ]) {
            const expected = path.join(__dirname, 'crate', file);
            expect(
              dependencies.some(
                (dep) => fs.realpathSync(dep) === fs.realpathSync(expected),
              ),
            ).toBe(true);
          }
        });
      },
    },
  ],
};
