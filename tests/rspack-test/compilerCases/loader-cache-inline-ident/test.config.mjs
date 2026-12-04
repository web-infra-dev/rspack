import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { CssExtractRspackPlugin, rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

async function assertBuild(
  compiler,
  name,
  { cacheInfo, counterFile, counter, temp, outputFile = 'main.js', contains },
) {
  const stats = await runCompiler(compiler);
  expect(stats.hasErrors()).toBe(false);
  const { cacheInfo: actualCacheInfo } = stats.toJson({
    all: false,
    cacheInfo: true,
  });
  expect(actualCacheInfo?.[`${name}|loader`]).toEqual(cacheInfo);
  expect(fs.readFileSync(counterFile, 'utf8')).toBe(counter);
  const output = fs.readFileSync(path.join(temp, name, outputFile), 'utf8');
  for (const text of contains) {
    expect(output).toContain(text);
  }
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [
  {
    name: 'inline-ident',
    description:
      'should reuse loader cache for right-side loader invoked via importModule ??ident inline request',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-inline-ident-'),
      );
      const counterFile = path.join(temp, 'runs.txt');

      function createCompiler(name) {
        return rspack({
          name,
          context: import.meta.dirname,
          mode: 'development',
          devtool: false,
          entry: './index.js',
          output: { path: path.join(temp, name), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              {
                test: /\.custom$/,
                type: 'javascript/auto',
                use: [
                  path.join(import.meta.dirname, 'pitch-import-loader.mjs'),
                  {
                    loader: path.join(import.meta.dirname, 'right-loader.mjs'),
                    options: { value: 'inline-cached', counterFile },
                    cache: true,
                    codeFilter: 'marker',
                  },
                ],
              },
            ],
          },
        });
      }

      const first = createCompiler('first');
      try {
        await assertBuild(first, 'first', {
          cacheInfo: { hits: 0, misses: 1, reused: 0, stores: 1 },
          counterFile,
          counter: 'x',
          temp,
          contains: ['inline-cached'],
        });

        const second = createCompiler('second');
        try {
          await assertBuild(second, 'second', {
            cacheInfo: { hits: 1, misses: 0, reused: 1, stores: 0 },
            counterFile,
            counter: 'x',
            temp,
            contains: ['inline-cached'],
          });
        } finally {
          await closeCompiler(second);
        }
      } finally {
        await closeCompiler(first);
        fs.rmSync(temp, { recursive: true, force: true });
      }
    },
  },
  {
    name: 'css-extract',
    description:
      'should reuse loader cache across CssExtractRspackPlugin inline importModule requests',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-css-extract-'),
      );
      const counterFile = path.join(temp, 'runs.txt');

      function createCompiler(name) {
        return rspack({
          name,
          context: import.meta.dirname,
          mode: 'development',
          devtool: false,
          entry: './css-entry.js',
          output: { path: path.join(temp, name), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              {
                test: /\.css$/,
                type: 'javascript/auto',
                use: [
                  CssExtractRspackPlugin.loader,
                  { loader: 'css-loader', cache: true },
                  {
                    loader: path.join(
                      import.meta.dirname,
                      'count-css-loader.mjs',
                    ),
                    options: { counterFile, color: 'crimson' },
                    cache: true,
                    codeFilter: 'COLOR_HIT',
                  },
                ],
              },
            ],
          },
          plugins: [new CssExtractRspackPlugin({ filename: 'main.css' })],
        });
      }

      const first = createCompiler('first');
      try {
        await assertBuild(first, 'first', {
          cacheInfo: { hits: 0, misses: 3, reused: 0, stores: 3 },
          counterFile,
          counter: 'x',
          temp,
          outputFile: 'main.css',
          contains: ['crimson', 'COLOR_SKIP'],
        });

        const second = createCompiler('second');
        try {
          await assertBuild(second, 'second', {
            cacheInfo: { hits: 3, misses: 0, reused: 3, stores: 0 },
            counterFile,
            counter: 'x',
            temp,
            outputFile: 'main.css',
            contains: ['crimson', 'COLOR_SKIP'],
          });
        } finally {
          await closeCompiler(second);
        }
      } finally {
        await closeCompiler(first);
        fs.rmSync(temp, { recursive: true, force: true });
      }
    },
  },
  {
    name: 'alias-query-cache',
    description:
      'should preserve alias query options and cache keys when optionless rule sets cache: true',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-alias-query-'),
      );
      const counterFile = path.join(temp, 'runs.txt');

      function createCompiler(name, value) {
        const aliasTarget = `${path.join(
          import.meta.dirname,
          'right-loader.mjs',
        )}?${new URLSearchParams({ value, counterFile }).toString()}`;
        return rspack({
          name,
          context: import.meta.dirname,
          mode: 'development',
          devtool: false,
          entry: './index.js',
          output: { path: path.join(temp, name), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          resolveLoader: {
            alias: {
              'aliased-right-loader': aliasTarget,
            },
          },
          module: {
            rules: [
              {
                test: /\.custom$/,
                type: 'javascript/auto',
                use: [{ loader: 'aliased-right-loader', cache: true }],
              },
            ],
          },
        });
      }

      const first = createCompiler('first', 'from-alias');
      try {
        await assertBuild(first, 'first', {
          cacheInfo: { hits: 0, misses: 1, reused: 0, stores: 1 },
          counterFile,
          counter: 'x',
          temp,
          contains: ['from-alias'],
        });

        const second = createCompiler('second', 'from-alias');
        try {
          await assertBuild(second, 'second', {
            cacheInfo: { hits: 1, misses: 0, reused: 1, stores: 0 },
            counterFile,
            counter: 'x',
            temp,
            contains: ['from-alias'],
          });

          const third = createCompiler('third', 'from-alias-v2');
          try {
            await assertBuild(third, 'third', {
              cacheInfo: { hits: 0, misses: 1, reused: 0, stores: 1 },
              counterFile,
              counter: 'xx',
              temp,
              contains: ['from-alias-v2'],
            });
          } finally {
            await closeCompiler(third);
          }
        } finally {
          await closeCompiler(second);
        }
      } finally {
        await closeCompiler(first);
        fs.rmSync(temp, { recursive: true, force: true });
      }
    },
  },
];
