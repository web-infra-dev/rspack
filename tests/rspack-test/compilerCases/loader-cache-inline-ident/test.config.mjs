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
const lessLoader = require.resolve('less-loader');
const testsNodeModules = path.join(import.meta.dirname, '../../node_modules');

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
                  { loader: cssLoader, cache: true },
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

      function createCompiler(name) {
        return rspack({
          name,
          context: import.meta.dirname,
          mode: 'development',
          devtool: false,
          entry: './query-entry.js',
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
                    loader: path.join(import.meta.dirname, 'query-loader.mjs'),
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
      'should reuse cached preprocessor and less-loader results in SSR builds that pair ignoreCssLoader with CssExtractRspackPlugin in client builds',
    async run() {
      const temp = fs.realpathSync(
        fs.mkdtempSync(
          path.join(os.tmpdir(), 'rspack-loader-cache-css-ssr-ignore-'),
        ),
      );
      const ignoreCssLoader = path.join(
        import.meta.dirname,
        'ignore-css-loader.mjs',
      );
      const ssrFixtureDir = path.join(import.meta.dirname, 'ssr');
      const clientCssModules = {
        auto: true,
        namedExport: false,
        localIdentName: '[name]__[local]',
      };
      const serverCssModules = {
        ...clientCssModules,
        exportOnlyLocals: true,
      };
      const countCssLoaderPath = path.join(
        import.meta.dirname,
        'count-css-loader.mjs',
      );

      try {
        for (const cacheType of ['memory', 'persistent']) {
          const runDir = path.join(temp, cacheType);
          const workDir = path.join(runDir, 'src');
          const cacheDir = path.join(runDir, 'cache');
          const counterFile = path.join(runDir, 'runs.txt');
          const varsLess = path.join(workDir, 'vars.less');
          fs.cpSync(ssrFixtureDir, workDir, { recursive: true });
          const initialVarsTime = new Date(Date.now() - 10_000);
          fs.utimesSync(varsLess, initialVarsTime, initialVarsTime);

          const createCache = () =>
            cacheType === 'memory'
              ? { type: 'memory' }
              : {
                  type: 'persistent',
                  maxMemoryGenerations: 0,
                  storage: { type: 'filesystem', directory: cacheDir },
                };

          const sharedCountCssLoader = {
            loader: countCssLoaderPath,
            options: { counterFile, color: 'crimson' },
            cache: true,
          };

          const createClientConfig = (name = 'client') => ({
            name,
            target: 'web',
            context: workDir,
            mode: 'development',
            devtool: false,
            entry: './entry.js',
            output: { path: path.join(runDir, name), filename: 'main.js' },
            cache: createCache(),
            experiments: { newCache: { loader: true, module: false } },
            resolveLoader: {
              modules: [testsNodeModules, 'node_modules'],
            },
            module: {
              rules: [
                {
                  test: /\.css$/,
                  type: 'javascript/auto',
                  use: [
                    CssExtractRspackPlugin.loader,
                    {
                      loader: 'css-loader',
                      options: { modules: clientCssModules },
                    },
                    sharedCountCssLoader,
                  ],
                },
                {
                  test: /\.less$/,
                  type: 'javascript/auto',
                  use: [
                    CssExtractRspackPlugin.loader,
                    {
                      loader: 'css-loader',
                      options: {
                        modules: clientCssModules,
                        importLoaders: 1,
                      },
                    },
                    'builtin:lightningcss-loader',
                    {
                      loader: 'less-loader',
                      cache: true,
                    },
                  ],
                },
              ],
            },
            plugins: [new CssExtractRspackPlugin({ filename: 'main.css' })],
          });

          const createServerConfig = (name, dependencies) => ({
            name,
            dependencies,
            target: 'node',
            context: workDir,
            mode: 'development',
            devtool: false,
            entry: './entry.js',
            output: { path: path.join(runDir, name), filename: 'main.js' },
            cache: createCache(),
            experiments: { newCache: { loader: true, module: false } },
            module: {
              rules: [
                {
                  test: /\.css$/,
                  type: 'javascript/auto',
                  use: [
                    {
                      loader: ignoreCssLoader,
                      options: { modules: serverCssModules },
                    },
                    {
                      loader: cssLoader,
                      options: {
                        modules: serverCssModules,
                        importLoaders: 0,
                      },
                    },
                    sharedCountCssLoader,
                  ],
                },
                {
                  test: /\.less$/,
                  type: 'javascript/auto',
                  use: [
                    {
                      loader: ignoreCssLoader,
                      options: { modules: serverCssModules },
                    },
                    {
                      loader: cssLoader,
                      options: {
                        modules: serverCssModules,
                        importLoaders: 0,
                      },
                    },
                    {
                      loader: lessLoader,
                      cache: true,
                    },
                  ],
                },
              ],
            },
          });

          const multi = rspack([
            createClientConfig(),
            createServerConfig('server', ['client']),
          ]);
          try {
            const multiStats = await runCompiler(multi);
            expect(multiStats.hasErrors()).toBe(false);
            const [clientStats, serverStats] = multiStats.stats;

            expect(
              clientStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
                'client|loader'
              ],
            ).toEqual({ hits: 0, misses: 4, reused: 0, stores: 4 });
            expect(
              serverStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
                'server|loader'
              ],
            ).toEqual({ hits: 2, misses: 0, reused: 2, stores: 0 });
            expect(fs.readFileSync(counterFile, 'utf8')).toBe('xx');

            const clientCss = fs.readFileSync(
              path.join(runDir, 'client', 'main.css'),
              'utf8',
            );
            expect(clientCss).toContain('crimson');
            expect(clientCss).toContain('#234567');
            expect(clientCss).toContain('#123456');
            expect(clientCss).toContain('app-module__btn');
            expect(clientCss).toContain('app-module__card');

            const clientJs = fs.readFileSync(
              path.join(runDir, 'client', 'main.js'),
              'utf8',
            );
            expect(clientJs).toContain('app-module__btn');
            expect(clientJs).toContain('app-module__card');

            const serverJs = fs.readFileSync(
              path.join(runDir, 'server', 'main.js'),
              'utf8',
            );
            expect(serverJs).toContain('app-module__btn');
            expect(serverJs).toContain('app-module__card');
            expect(serverJs).not.toContain('crimson');
            expect(serverJs).not.toContain('#234567');
            expect(serverJs).not.toContain('#123456');
            expect(serverJs).not.toContain('___CSS_LOADER_EXPORT___');

            expect(serverStats.compilation.fileDependencies.has(varsLess)).toBe(
              true,
            );
          } finally {
            await closeCompiler(multi);
          }

          if (cacheType === 'persistent') {
            const reopened = rspack(createServerConfig('server-reopen'));
            try {
              const stats = await runCompiler(reopened);
              expect(stats.hasErrors()).toBe(false);
              expect(
                stats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
                  'server-reopen|loader'
                ],
              ).toEqual({ hits: 2, misses: 0, reused: 2, stores: 0 });
              expect(fs.readFileSync(counterFile, 'utf8')).toBe('xx');
            } finally {
              await closeCompiler(reopened);
            }

            // Editing an @imported .less dependency invalidates only less-loader.
            const updatedVarsTime = new Date(initialVarsTime.getTime() + 5_000);
            fs.writeFileSync(varsLess, '@brand: #654321;\n');
            fs.utimesSync(varsLess, updatedVarsTime, updatedVarsTime);

            const invalidated = rspack(createServerConfig('server-invalidated'));
            try {
              const stats = await runCompiler(invalidated);
              expect(stats.hasErrors()).toBe(false);
              expect(
                stats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
                  'server-invalidated|loader'
                ],
              ).toEqual({ hits: 2, misses: 0, reused: 1, stores: 1 });
              expect(fs.readFileSync(counterFile, 'utf8')).toBe('xx');
            } finally {
              await closeCompiler(invalidated);
            }

            // Client build should reuse the updated less-loader entry written by server.
            const clientReopen = rspack(createClientConfig('client-reopen'));
            try {
              const stats = await runCompiler(clientReopen);
              expect(stats.hasErrors()).toBe(false);
              expect(
                stats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
                  'client-reopen|loader'
                ],
              ).toEqual({ hits: 4, misses: 0, reused: 4, stores: 0 });
              expect(fs.readFileSync(counterFile, 'utf8')).toBe('xx');
              const updatedClientCss = fs.readFileSync(
                path.join(runDir, 'client-reopen', 'main.css'),
                'utf8',
              );
              expect(updatedClientCss).toContain('#654321');
              expect(updatedClientCss).not.toContain('#123456');
            } finally {
              await closeCompiler(clientReopen);
            }
          }
        }
      } finally {
        fs.rmSync(temp, { recursive: true, force: true });
      }
    },
  },
];
