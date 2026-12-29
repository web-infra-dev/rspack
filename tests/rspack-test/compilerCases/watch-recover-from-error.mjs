import fs from 'node:fs';
import path from 'node:path';

const PLUGIN = 'WatchRecoverFromError';
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// The hook throws during the rebuild for `b.js`, the next edit only touches `a.js`.
const createCase = (hook, nativeWatcher) => {
  const name = `watch-recover-from-error-${hook.toLowerCase()}${nativeWatcher ? '-native' : ''}`;
  let source;
  let shouldThrow = false;
  const write = (file, content) =>
    fs.writeFileSync(path.join(source, file), content);

  /** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
  return {
    name,
    description: `should keep watching after ${hook} throws in a rebuild${nativeWatcher ? ' (native watcher)' : ''}`,
    options(context) {
      const directory = context.getDist(name);
      fs.rmSync(directory, { recursive: true, force: true });
      fs.mkdirSync(path.join(directory, 'src'), { recursive: true });
      source = fs.realpathSync(path.join(directory, 'src'));
      write('a.js', 'require("./b"); module.exports = "a1";');
      write('b.js', 'module.exports = "b1";');
      return {
        context: source,
        mode: 'development',
        devtool: false,
        entry: './a.js',
        output: { path: path.join(directory, 'dist'), filename: 'main.js' },
        experiments: { nativeWatcher },
        plugins: [
          (compiler) => {
            const tap = (target) =>
              target.hooks[hook].tap(PLUGIN, () => {
                if (shouldThrow) throw new Error(`${hook} failed`);
              });
            if (hook in compiler.hooks) tap(compiler);
            else compiler.hooks.compilation.tap(PLUGIN, tap);
          },
        ],
      };
    },
    compiler(_context, compiler) {
      compiler.outputFileSystem = fs;
    },
    async build(_context, compiler) {
      const results = [];
      const watching = compiler.watch({ aggregateTimeout: 50 }, (error) => {
        results.push(error ? error.message : 'done');
      });
      const nextResult = async () => {
        const deadline = Date.now() + 10_000;
        while (results.length === 0) {
          if (Date.now() > deadline) throw new Error('No build was triggered');
          await wait(20);
        }
        // Let trailing rebuilds caused by the same edit settle.
        await wait(300);
        return results.splice(0).pop();
      };

      try {
        expect(await nextResult()).toBe('done');

        shouldThrow = true;
        write('b.js', 'module.exports = "b2";');
        expect(await nextResult()).toContain(`${hook} failed`);

        shouldThrow = false;
        write('a.js', 'require("./b"); module.exports = "a2";');
        expect(await nextResult()).toBe('done');

        const output = fs.readFileSync(
          path.join(compiler.outputPath, 'main.js'),
          'utf-8',
        );
        expect(output).toContain('a2');
        expect(output).toContain('b2');
      } finally {
        await new Promise((resolve) => watching.close(resolve));
      }
    },
  };
};

export default [
  createCase('watchRun', false),
  createCase('thisCompilation', false),
  createCase('processAssets', false),
  createCase('done', false),
  createCase('processAssets', true),
];
