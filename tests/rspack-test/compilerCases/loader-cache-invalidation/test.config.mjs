import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description:
    'should ignore top-level cache.version and invalidate loader cache via rule cache.version',
  async run() {
    const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-loader-cache-'));
    const directory = path.join(temp, 'cache');
    const counterFile = path.join(temp, 'loader-runs.txt');
    const buildDependency = path.join(temp, 'config.js');
    const loader = path.join(
      import.meta.dirname,
      '../../multiCompilerCases/loader-cache/count-loader.mjs',
    );

    function createCompiler(mode, version, name, loaderCache = true) {
      return rspack({
        context: import.meta.dirname,
        entry: './index.js',
        mode,
        devtool: false,
        incremental: false,
        optimization: { minimize: false },
        output: { path: path.join(temp, 'dist') },
        cache: {
          type: 'persistent',
          name,
          version,
          buildDependencies: [buildDependency],
          maxMemoryGenerations: 0,
          storage: { type: 'filesystem', directory },
        },
        snapshot: { buildDependencies: { timestamp: false, hash: true } },
        experiments: {
          newCache: {
            codeGeneration: false,
            devtool: false,
            loader: true,
            minimize: false,
            module: true,
            resolver: false,
          },
        },
        module: {
          rules: [
            {
              test: /index\.js$/,
              use: [{ loader, options: { counterFile }, cache: loaderCache }],
            },
          ],
        },
      });
    }

    let loaderRuns = 0;
    // Closing a compiler must release its database without waiting for JS GC.
    const closedCompilers = [];
    async function checkBuild(compiler, expectedHits) {
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo?.['|loader']?.hits ?? 0).toBe(expectedHits);
      if (expectedHits === 0) loaderRuns++;
      expect(fs.readFileSync(counterFile, 'utf8')).toBe('x'.repeat(loaderRuns));
    }

    async function build(mode, version, expectedHits, name, loaderCache = true) {
      const compiler = createCompiler(mode, version, name, loaderCache);
      try {
        await checkBuild(compiler, expectedHits);
      } finally {
        await closeCompiler(compiler);
        closedCompilers.push(compiler);
      }
    }

    try {
      fs.writeFileSync(buildDependency, 'module.exports = 1;');
      await build('development', 'first', 0);

      fs.writeFileSync(buildDependency, 'module.exports = 42;');
      await build('development', 'first', 1);
      await build('production', 'first', 1);
      await build('production', 'second', 1);
      await build('production', 'second', 1, 'custom');

      const active = createCompiler('production', 'second', 'active');
      try {
        await checkBuild(active, 1);
        await build('production', 'third', 1, 'different-version');
        await build('production', 'second', 1, 'same-version');
      } finally {
        await closeCompiler(active);
      }
      await build('production', 'third', 1);
      await build('production', 'third', 1, 'reopen');

      // Empty cache object `{}` shares the same etag as `cache: true`.
      await build('production', 'third', 1, 'loader-empty-object', {});
      await build('production', 'third', 0, 'loader-v1', { version: 'v1' });
      await build('production', 'fourth', 1, 'loader-v1-reopen', {
        version: 'v1',
      });
      await build('production', 'fourth', 0, 'loader-v2', { version: 'v2' });
      await build('production', 'fourth', 0, 'loader-v1-again', {
        version: 'v1',
      });

      expect(fs.existsSync(path.join(directory, 'loader'))).toBe(true);
      expect(closedCompilers).toHaveLength(14);

      const invalidConfigs = [
        [
          'invalid',
          'Expected a boolean or object at `ruleSet[1].rules[0].use[0].cache`.',
        ],
        [
          null,
          'Expected a boolean or object at `ruleSet[1].rules[0].use[0].cache`.',
        ],
        [
          [],
          'Expected a boolean or object at `ruleSet[1].rules[0].use[0].cache`.',
        ],
        [
          { version: 123 },
          'Expected a string at `ruleSet[1].rules[0].use[0].cache.version`.',
        ],
      ];
      for (const [invalidCache, expectedMessage] of invalidConfigs) {
        const compiler = createCompiler(
          'development',
          'first',
          'invalid-cache',
          invalidCache,
        );
        try {
          await expect(runCompiler(compiler)).rejects.toThrow(expectedMessage);
        } finally {
          await closeCompiler(compiler);
        }
      }
    } finally {
      fs.rmSync(temp, { recursive: true, force: true });
    }
  },
};
