import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import vm from 'node:vm';
import { lazyCompilationMiddleware, rspack } from '@rspack/core';

const variants = [
  {
    name: 'named-no-split',
    chunkIds: 'named',
    splitChunks: false,
    incremental: undefined,
  },
  {
    name: 'named-no-split-non-incremental',
    chunkIds: 'named',
    splitChunks: false,
    incremental: false,
  },
  {
    name: 'deterministic-split',
    chunkIds: 'deterministic',
    splitChunks: { chunks: 'async', minSize: 0 },
    incremental: undefined,
  },
];

export default variants.map(({ name, chunkIds, splitChunks, incremental }) => {
  let middleware;
  return {
    name,
    description:
      'preserves dormant proxy chunk id and applies HMR when activating a lazy feature with a shared dynamic import',
    options(context) {
      return {
        context: context.getDist('input'),
        mode: 'development',
        target: 'node',
        cache: false,
        devtool: false,
        entry: './entry.js',
        output: {
          path: context.getDist('output'),
        },
        incremental,
        optimization: {
          splitChunks,
          chunkIds,
        },
        lazyCompilation: {
          entries: false,
          imports: true,
        },
        plugins: [new rspack.HotModuleReplacementPlugin()],
      };
    },
    compiler(_context, compiler) {
      compiler.outputFileSystem = fs;
      middleware = lazyCompilationMiddleware(compiler);
    },
    async build(context, compiler) {
      const input = context.getDist('input');
      const output = context.getDist('output');
      fs.mkdirSync(input, { recursive: true });
      fs.writeFileSync(context.getDist('package.json'), '{"type":"commonjs"}');

      const files = {
        'package.json': '{}',
        'entry.js': `import { dormant } from "./owner.js";
globalThis.lazySharedProxyHmr.dormant = dormant;
globalThis.lazySharedProxyHmr.feature = () => import("./feature.js");
globalThis.lazySharedProxyHmr.hot = module.hot;
globalThis.lazySharedProxyHmr.update = () => module.hot.check(true);`,
        'owner.js': 'export const dormant = () => import("./leaf.js");',
        'feature.js': 'export const load = () => import("./leaf.js");',
        'leaf.js': 'export const value = 1;',
      };
      for (const [file, source] of Object.entries(files)) {
        fs.writeFileSync(path.join(input, file), source);
      }

      const builds = [];
      const waiters = [];
      const nextBuild = () =>
        builds.length > 0
          ? Promise.resolve(builds.shift())
          : new Promise((resolve, reject) => {
              const timer = setTimeout(
                () => reject(new Error('Timed out waiting for rebuild')),
                10000,
              );
              waiters.push((result) => {
                clearTimeout(timer);
                resolve(result);
              });
            });

      const watching = compiler.watch({}, (error, stats) => {
        const result = {
          error:
            error ??
            (stats?.hasErrors()
              ? new Error(stats.toString({ all: false, errors: true }))
              : undefined),
          stats,
        };
        (waiters.shift() ?? ((item) => builds.push(item)))(result);
      });

      const getDormantLine = () => {
        const entry = path.join(output, 'main.js');
        const line = fs
          .readFileSync(entry, 'utf8')
          .split('\n')
          .find((s) => s.startsWith('const dormant ='));
        assert.ok(line, 'missing dormant import line in main.js');
        return line;
      };

      const getLeafGroupChunkIds = (compilation) => {
        const result = new Map();
        for (const group of compilation.chunkGroups) {
          for (const { module, request } of group.origins) {
            if (request === './leaf.js') {
              result.set(
                path.basename(module.nameForCondition()),
                group.chunks.map((chunk) => chunk.id),
              );
            }
          }
        }
        return result;
      };

      const state = (globalThis.lazySharedProxyHmr = {});
      try {
        const initial = await nextBuild();
        assert.equal(initial.error, undefined, initial.error?.message);

        const beforeLine = getDormantLine();
        const beforeGroups = getLeafGroupChunkIds(initial.stats.compilation);
        assert.equal(beforeGroups.get('owner.js')?.length, 1);

        const entryFile = path.join(output, 'main.js');
        vm.runInThisContext(
          `(function(require, __dirname, __filename) { ${fs.readFileSync(entryFile, 'utf8')}\n})`,
        )(createRequire(entryFile), output, entryFile);

        const proxy = Array.from(initial.stats.compilation.modules).find(
          (m) =>
            m.identifier().startsWith('lazy-compilation-proxy|') &&
            m.identifier().endsWith('feature.js'),
        );
        assert.ok(proxy, 'missing lazy proxy for feature.js');

        await middleware(
          {
            method: 'POST',
            url: '/_rspack/lazy/trigger',
            body: proxy.identifier(),
          },
          { writeHead() {}, write() {}, end() {} },
        );

        const updated = await nextBuild();
        assert.equal(updated.error, undefined, updated.error?.message);

        const afterLine = getDormantLine();
        assert.equal(afterLine, beforeLine);

        const afterGroups = getLeafGroupChunkIds(updated.stats.compilation);
        assert.deepEqual(
          afterGroups.get('owner.js'),
          beforeGroups.get('owner.js'),
        );
        assert.deepEqual(
          afterGroups.get('feature.js'),
          beforeGroups.get('owner.js'),
        );

        await state.update();
        assert.equal(state.hot.status(), 'idle');
      } finally {
        delete globalThis.lazySharedProxyHmr;
        await new Promise((resolve) => watching.close(resolve));
      }
    },
  };
});
