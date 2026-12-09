import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

const loaderPath = path.join(import.meta.dirname, 'loader.mjs');

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'should support loader cache object with version',
  async run() {
    const temp = fs.mkdtempSync(
      path.join(os.tmpdir(), 'rspack-loader-cache-object-'),
    );
    const entry = path.join(temp, 'index.js');
    fs.copyFileSync(path.join(import.meta.dirname, 'index.js'), entry);

    const directory = path.join(temp, 'cache');
    const dist = path.join(temp, 'dist');

    let totalRuns = 0;

    async function buildAndCheck({
      name,
      mode = 'development',
      cacheType = 'persistent',
      loaderCache,
      options,
      counterFile,
      expectedCacheInfo,
      expectRun,
      expectedBundleSubstrings = [],
    }) {
      const compiler = rspack({
        name,
        context: temp,
        entry,
        mode,
        devtool: false,
        incremental: false,
        optimization: { minimize: false },
        output: { path: dist, filename: 'bundle.js' },
        cache:
          cacheType === 'memory'
            ? { type: 'memory' }
            : {
                type: 'persistent',
                name,
                maxMemoryGenerations: 0,
                storage: { type: 'filesystem', directory },
              },
        experiments: {
          newCache: {
            codeGeneration: false,
            devtool: false,
            loader: true,
            minimize: false,
            module: false,
            resolver: false,
          },
        },
        module: {
          rules: [
            {
              test: /index\.js$/,
              use: [
                {
                  loader: loaderPath,
                  options,
                  cache: loaderCache,
                },
              ],
            },
          ],
        },
      });
      try {
        const stats = await runCompiler(compiler);
        expect(stats.hasErrors()).toBe(false);
        const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
        expect(cacheInfo?.[`${name ?? ''}|loader`]).toEqual(expectedCacheInfo);
        if (expectRun) totalRuns++;
        expect(fs.readFileSync(counterFile, 'utf8')).toBe(
          'x'.repeat(totalRuns),
        );
        const bundle = fs.readFileSync(path.join(dist, 'bundle.js'), 'utf8');
        for (const text of expectedBundleSubstrings) {
          expect(bundle).toContain(text);
        }
      } finally {
        await closeCompiler(compiler);
      }
    }

    try {
      const counterFile = path.join(temp, 'runs.txt');

      // 1. Empty cache object `{}` behaves like `true` (keep the first memory-cache
      //    compiler open so the shared memory loader cache stays alive).
      const memEntry = path.join(temp, 'mem-index.js');
      fs.copyFileSync(entry, memEntry);
      const createMemCompiler = (name) =>
        rspack({
          name,
          context: temp,
          entry: memEntry,
          mode: 'development',
          devtool: false,
          incremental: false,
          optimization: { minimize: false },
          output: { path: path.join(temp, 'mem-dist'), filename: 'bundle.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              {
                test: /mem-index\.js$/,
                use: [
                  {
                    loader: loaderPath,
                    options: { counterFile },
                    cache: {},
                  },
                ],
              },
            ],
          },
        });
      const memFirst = createMemCompiler('empty-object-1');
      try {
        const firstStats = await runCompiler(memFirst);
        expect(firstStats.hasErrors()).toBe(false);
        const firstInfo = firstStats.toJson({ all: false, cacheInfo: true });
        expect(firstInfo.cacheInfo?.['empty-object-1|loader']).toEqual({
          hits: 0,
          misses: 1,
          reused: 0,
          stores: 1,
        });

        const memSecond = createMemCompiler('empty-object-2');
        try {
          const secondStats = await runCompiler(memSecond);
          expect(secondStats.hasErrors()).toBe(false);
          const secondInfo = secondStats.toJson({ all: false, cacheInfo: true });
          expect(secondInfo.cacheInfo?.['empty-object-2|loader']).toEqual({
            hits: 1,
            misses: 0,
            reused: 1,
            stores: 0,
          });
        } finally {
          await closeCompiler(memSecond);
        }
      } finally {
        await closeCompiler(memFirst);
      }
      totalRuns += 1;
      expect(fs.readFileSync(counterFile, 'utf8')).toBe('x');

      // 2. `cache.version` across persistent cache reopen.
      const miss = { hits: 0, misses: 1, reused: 0, stores: 1 };
      const hit = { hits: 1, misses: 0, reused: 1, stores: 0 };
      const baseOptions = { counterFile };
      const createCacheOption = (mode) => ({
        version: JSON.stringify({ mode }),
      });

      await buildAndCheck({
        name: 'version-dev-1',
        mode: 'development',
        loaderCache: createCacheOption('development'),
        options: baseOptions,
        counterFile,
        expectedCacheInfo: miss,
        expectRun: true,
        expectedBundleSubstrings: ['"mode":"development"'],
      });

      // Same version still hits persistent cache after reopen.
      await buildAndCheck({
        name: 'version-dev-2',
        mode: 'development',
        loaderCache: createCacheOption('development'),
        options: baseOptions,
        counterFile,
        expectedCacheInfo: hit,
        expectRun: false,
        expectedBundleSubstrings: ['"mode":"development"'],
      });

      // Changing version invalidates etag and refreshes output.
      await buildAndCheck({
        name: 'version-prod-1',
        mode: 'production',
        loaderCache: createCacheOption('production'),
        options: baseOptions,
        counterFile,
        expectedCacheInfo: miss,
        expectRun: true,
        expectedBundleSubstrings: ['"mode":"production"'],
      });

      await buildAndCheck({
        name: 'version-prod-2',
        mode: 'production',
        loaderCache: createCacheOption('production'),
        options: baseOptions,
        counterFile,
        expectedCacheInfo: hit,
        expectRun: false,
        expectedBundleSubstrings: ['"mode":"production"'],
      });

      // Switching back to previous version misses because the single key's etag changed.
      await buildAndCheck({
        name: 'version-dev-3',
        mode: 'development',
        loaderCache: createCacheOption('development'),
        options: baseOptions,
        counterFile,
        expectedCacheInfo: miss,
        expectRun: true,
        expectedBundleSubstrings: ['"mode":"development"'],
      });

      // 3. Non-JSON-serializable options still disable caching safely even with `cache` object.
      for (const name of ['non-serializable-1', 'non-serializable-2']) {
        await buildAndCheck({
          name,
          mode: 'development',
          loaderCache: { version: 'v1' },
          options: { ...baseOptions, nonSerializable: () => {} },
          counterFile,
          expectedCacheInfo: undefined,
          expectRun: true,
        });
      }

      // 4. Invalid `cache` config values throw validation errors.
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
        const compiler = rspack({
          context: temp,
          entry,
          module: {
            rules: [
              {
                test: /index\.js$/,
                use: [{ loader: loaderPath, cache: invalidCache }],
              },
            ],
          },
        });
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
