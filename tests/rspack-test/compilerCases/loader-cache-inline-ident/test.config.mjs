import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { CssExtractRspackPlugin, rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

const require = createRequire(import.meta.url);
const cssLoader = require.resolve('css-loader');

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
  {
    name: 'css-extract-cross-rule-reuse',
    description:
      'should reuse loader cache populated under CssExtractRspackPlugin in a plain CSS rule with a different rule index',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-css-cross-rule-'),
      );
      const counterFile = path.join(temp, 'runs.txt');

      const first = rspack({
        name: 'first',
        context: import.meta.dirname,
        mode: 'development',
        devtool: false,
        entry: './css-entry.js',
        output: { path: path.join(temp, 'first'), filename: 'main.js' },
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

      try {
        await assertBuild(first, 'first', {
          cacheInfo: { hits: 0, misses: 3, reused: 0, stores: 3 },
          counterFile,
          counter: 'x',
          temp,
          outputFile: 'main.css',
          contains: ['crimson', 'COLOR_SKIP'],
        });

        const second = rspack({
          name: 'second',
          context: import.meta.dirname,
          mode: 'development',
          devtool: false,
          entry: './css-entry.js',
          output: { path: path.join(temp, 'second'), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              { test: /\.unused$/, use: [] },
              {
                test: /\.css$/,
                type: 'javascript/auto',
                use: [
                  { loader: 'css-loader', cache: true },
                  {
                    loader: './count-css-loader.mjs',
                    options: { counterFile, color: 'crimson' },
                    cache: true,
                    codeFilter: 'COLOR_HIT',
                  },
                ],
              },
            ],
          },
        });
        try {
          await assertBuild(second, 'second', {
            cacheInfo: { hits: 3, misses: 0, reused: 3, stores: 0 },
            counterFile,
            counter: 'x',
            temp,
            outputFile: 'main.js',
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
    name: 'resource-query-isolation',
    description:
      'should isolate loader cache entries for the same file with different resource queries',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-resource-query-'),
      );
      const counterFile = path.join(temp, 'runs.txt');
      const loaderFile = path.join(temp, 'query-loader.mjs');
      fs.writeFileSync(path.join(temp, 'target.custom'), '/* target */\n');
      fs.writeFileSync(
        path.join(temp, 'entry.js'),
        [
          "import a from './target.custom?variant=a';",
          "import b from './target.custom?variant=b';",
          'console.log(a, b);',
        ].join('\n'),
      );
      fs.writeFileSync(
        loaderFile,
        [
          "import fs from 'node:fs';",
          'export default function queryLoader() {',
          '  const { counterFile } = this.getOptions();',
          "  fs.appendFileSync(counterFile, 'x');",
          '  return `export default ${JSON.stringify(this.resourceQuery)};`;',
          '}',
        ].join('\n'),
      );

      function createCompiler(name) {
        return rspack({
          name,
          context: temp,
          mode: 'development',
          devtool: false,
          entry: './entry.js',
          output: { path: path.join(temp, name), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              {
                test: /\.custom$/,
                type: 'javascript/auto',
                use: [
                  {
                    loader: loaderFile,
                    options: { counterFile },
                    cache: true,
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
          cacheInfo: { hits: 0, misses: 2, reused: 0, stores: 2 },
          counterFile,
          counter: 'xx',
          temp,
          contains: ['"?variant=a"', '"?variant=b"'],
        });

        const second = createCompiler('second');
        try {
          await assertBuild(second, 'second', {
            cacheInfo: { hits: 2, misses: 0, reused: 2, stores: 0 },
            counterFile,
            counter: 'xx',
            temp,
            contains: ['"?variant=a"', '"?variant=b"'],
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
    name: 'css-extract-ssr-ignore-loader',
    description:
      'should reuse cached preprocessor loader results in SSR builds that pair ignoreCssLoader with CssExtractRspackPlugin in web builds',
    async run() {
      const temp = fs.mkdtempSync(
        path.join(os.tmpdir(), 'rspack-loader-cache-css-ssr-ignore-'),
      );
      const counterFile = path.join(temp, 'runs.txt');
      const ignoreCssLoader = path.join(temp, 'ignore-css-loader.mjs');
      fs.writeFileSync(
        path.join(temp, 'plain.css'),
        '/* COLOR_HIT */\n.plain { color: COLOR; }\n',
      );
      fs.writeFileSync(
        path.join(temp, 'app.module.css'),
        '/* COLOR_HIT */\n.btn { color: COLOR; }\n',
      );
      fs.writeFileSync(
        path.join(temp, 'entry.js'),
        [
          "import './plain.css';",
          "import styles from './app.module.css';",
          'console.log(styles.btn);',
        ].join('\n'),
      );
      fs.writeFileSync(
        ignoreCssLoader,
        [
          'export function pitch() {',
          "  if (!this.resourcePath.endsWith('.module.css')) {",
          "    return '';",
          '  }',
          '}',
          'export default function (source) {',
          "  return source.includes('___CSS_LOADER_EXPORT___') ? '' : source;",
          '}',
        ].join('\n'),
      );

      const sharedCountCssLoader = {
        loader: path.join(import.meta.dirname, 'count-css-loader.mjs'),
        options: { counterFile, color: 'crimson' },
        cache: true,
      };

      const web = rspack({
        name: 'web',
        context: temp,
        mode: 'development',
        devtool: false,
        entry: './entry.js',
        output: { path: path.join(temp, 'web'), filename: 'main.js' },
        cache: { type: 'memory' },
        experiments: { newCache: { loader: true, module: false } },
        module: {
          rules: [
            {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [
                CssExtractRspackPlugin.loader,
                {
                  loader: cssLoader,
                  options: { modules: { auto: true, namedExport: false } },
                },
                sharedCountCssLoader,
              ],
            },
          ],
        },
        plugins: [new CssExtractRspackPlugin({ filename: 'main.css' })],
      });

      try {
        await assertBuild(web, 'web', {
          cacheInfo: { hits: 0, misses: 2, reused: 0, stores: 2 },
          counterFile,
          counter: 'xx',
          temp,
          outputFile: 'main.css',
          contains: ['crimson'],
        });

        const ssr = rspack({
          name: 'ssr',
          context: temp,
          mode: 'development',
          devtool: false,
          entry: './entry.js',
          output: { path: path.join(temp, 'ssr'), filename: 'main.js' },
          cache: { type: 'memory' },
          experiments: { newCache: { loader: true, module: false } },
          module: {
            rules: [
              {
                test: /\.css$/,
                type: 'javascript/auto',
                use: [
                  ignoreCssLoader,
                  {
                    loader: cssLoader,
                    options: {
                      modules: {
                        auto: true,
                        namedExport: false,
                        exportOnlyLocals: true,
                      },
                    },
                  },
                  sharedCountCssLoader,
                ],
              },
            ],
          },
        });
        try {
          await assertBuild(ssr, 'ssr', {
            cacheInfo: { hits: 1, misses: 0, reused: 1, stores: 0 },
            counterFile,
            counter: 'xx',
            temp,
            outputFile: 'main.js',
            contains: ['btn'],
          });
        } finally {
          await closeCompiler(ssr);
        }
      } finally {
        await closeCompiler(web);
        fs.rmSync(temp, { recursive: true, force: true });
      }
    },
  },
];
