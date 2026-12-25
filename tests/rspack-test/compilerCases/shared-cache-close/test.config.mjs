import fs from 'node:fs';
import path from 'node:path';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';

function createOptions(
  context,
  name,
  type,
  { readonly = false, maxMemoryGenerations = Infinity } = {},
) {
  return {
    name,
    context: context.getSource(),
    mode: 'development',
    entry: './index.js',
    output: { path: context.getDist(name) },
    cache:
      type === 'memory'
        ? { type }
        : {
            type: 'persistent',
            readonly,
            maxMemoryGenerations,
            storage: {
              type: 'filesystem',
              directory: context.getDist('cache'),
            },
          },
    module: {
      rules: [
        {
          test: /index\.js$/,
          use: [
            {
              loader: './count-loader.mjs',
              options: { counterFile: context.getDist('loader-runs.txt') },
              cache: true,
            },
          ],
        },
      ],
    },
  };
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
const closeCases = ['persistent', 'memory'].map((type) => ({
  name: type,
  description: `should keep the shared ${type} loader cache alive until the last compiler closes`,
  options(context) {
    fs.rmSync(context.getDist('cache'), { recursive: true, force: true });
    fs.rmSync(context.getDist('loader-runs.txt'), { force: true });
    return createOptions(context, 'first', type);
  },
  async build(context, first) {
    const second = rspack(createOptions(context, 'second', type));
    const third = rspack(createOptions(context, 'third', type));
    const loaderRuns = () =>
      fs.readFileSync(context.getDist('loader-runs.txt'), 'utf8');
    try {
      try {
        expect((await runCompiler(first)).hasErrors()).toBe(false);
        expect((await runCompiler(second)).hasErrors()).toBe(false);
        expect(loaderRuns()).toBe('x');
      } finally {
        await closeCompiler(first);
      }

      expect((await runCompiler(third)).hasErrors()).toBe(false);
      expect(loaderRuns()).toBe('x');
    } finally {
      await Promise.all([closeCompiler(third), closeCompiler(second)]);
    }

    const fourth = rspack(createOptions(context, 'fourth', type));
    try {
      expect((await runCompiler(fourth)).hasErrors()).toBe(false);
      expect(loaderRuns()).toBe(type === 'memory' ? 'xx' : 'x');
    } finally {
      await closeCompiler(fourth);
    }
  },
}));

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const readonlyCase = {
  name: 'readonly-first',
  description: 'should enforce loader cache readonly per compiler',
  options(context) {
    fs.rmSync(context.getDist('cache'), { recursive: true, force: true });
    fs.rmSync(context.getDist('loader-runs.txt'), { force: true });
    return createOptions(context, 'reader', 'persistent', {
      readonly: true,
      maxMemoryGenerations: 0,
    });
  },
  async build(context, reader) {
    const createCompiler = (name, readonly) =>
      rspack(
        createOptions(context, name, 'persistent', {
          readonly,
          maxMemoryGenerations: 0,
        }),
      );

    async function build(compiler, expected) {
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo?.[`${compiler.compilerPath}|LoaderRunner`]).toEqual(expected);
    }

    const writer = createCompiler('writer', false);
    try {
      await build(reader, { hits: 0, misses: 1, reused: 0, stores: 0 });
      await build(writer, { hits: 0, misses: 1, reused: 0, stores: 1 });
    } finally {
      await Promise.all([closeCompiler(reader), closeCompiler(writer)]);
    }

    const reopened = createCompiler('reopened', true);
    try {
      await build(reopened, { hits: 1, misses: 0, reused: 1, stores: 0 });
    } finally {
      await closeCompiler(reopened);
    }
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const loaderLockRetry = {
  name: 'loader-lock-retry',
  description: 'should resume persisting loader results after a reader closes',
  options(context) {
    return createOptions(context, 'seed', 'persistent');
  },
  async build(context, seed) {
    expect((await runCompiler(seed)).hasErrors()).toBe(false);
    await context.closeCompiler();

    const reader = rspack({
      ...createOptions(context, 'reader', 'persistent', { readonly: true }),
      infrastructureLogging: { level: 'none' },
    });
    const createWriter = (name) =>
      rspack({
        ...createOptions(context, name, 'persistent', {
          maxMemoryGenerations: 0,
        }),
        // Use a different resource key so the pre-warmed entry cannot supply a hit.
        entry: './index.js?writer',
        incremental: false,
      });
    async function checkReuse(compiler, expected) {
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo[`${compiler.compilerPath}|LoaderRunner`].reused).toBe(expected);
    }

    let writer;
    try {
      try {
        await checkReuse(reader, 1);
        writer = createWriter('writer');
        await checkReuse(writer, 0);
        // A second attempt while the reader is still alive must also fall back.
        await checkReuse(writer, 0);
      } finally {
        await closeCompiler(reader);
      }
      await checkReuse(writer, 0);
    } finally {
      if (writer) await closeCompiler(writer);
    }

    // A fresh compiler name bypasses the writer's module cache.
    const reopened = createWriter('reopened');
    try {
      await checkReuse(reopened, 1);
    } finally {
      await closeCompiler(reopened);
    }
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const sourceMapCase = {
  name: 'source-map',
  description: 'should only reuse loader results with matching source map requirements',
  options(context) {
    return createSourceMapOptions(context, 'first', false);
  },
  async build(context, first) {
    const cheap = rspack(
      createSourceMapOptions(context, 'cheap', 'cheap-source-map'),
    );
    const full = rspack(createSourceMapOptions(context, 'full', 'source-map'));
    const reused = rspack(createSourceMapOptions(context, 'reused', 'source-map'));
    try {
      for (const [compiler, hits] of [
        [first, 0],
        [cheap, 1],
        [full, 0],
        [reused, 1],
      ]) {
        const stats = await runCompiler(compiler);
        expect(stats.hasErrors()).toBe(false);
        const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
        expect(cacheInfo?.[`${compiler.compilerPath}|LoaderRunner`]).toEqual({
          hits,
          misses: 1 - hits,
          reused: hits,
          stores: 1 - hits,
        });
      }

      for (const compiler of [full, reused]) {
        const bundle = fs.readFileSync(
          path.join(compiler.outputPath, 'main.js'),
          'utf8',
        );
        expect(bundle).toContain('expect(true).toBe(true)');
      }
    } finally {
      await Promise.all([first, cheap, full, reused].map(closeCompiler));
    }
  },
};

function createSourceMapOptions(context, name, devtool) {
  return {
    ...createOptions(context, name, 'memory'),
    entry: './source-map.js',
    devtool,
    module: {
      rules: [
        {
          test: /source-map\.js$/,
          use: [{ loader: './source-map-loader.mjs', cache: true }],
        },
      ],
    },
  };
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const loaderOptionsCase = {
  name: 'loader-options',
  description: 'should disable loader caching for non-serializable rule options',
  options(context) {
    return createSourceMapOptions(context, 'first', 'source-map');
  },
  async build(context, first) {
    async function check(compiler, sourceMap, expected) {
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo?.[`${compiler.compilerPath}|LoaderRunner`]).toEqual(expected);
      const bundle = stats.compilation.getAsset('main.js').source.source();
      expect(bundle.toString()).toContain(`expect(${sourceMap}).toBe(true)`);
    }

    const miss = { hits: 0, misses: 1, reused: 0, stores: 1 };
    await check(first, true, miss);

    const cases = [
      ['rule-function', { nested: [() => {}] }],
      ['rule-bigint', { value: 1n }],
    ];
    for (const [name, ruleOptions] of cases) {
      const options = createSourceMapOptions(context, name, 'source-map');
      options.module.rules[0].use[0].options = ruleOptions;
      const compiler = rspack(options);
      try {
        await check(compiler, true, undefined);
      } finally {
        await closeCompiler(compiler);
      }
    }
  },
};

function createSwcSourceMapOptions(context, name, devtool) {
  const options = createOptions(context, name, 'memory');
  options.devtool = devtool;
  options.module.rules[0].use = [{ loader: 'builtin:swc-loader', cache: true }];
  return options;
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const swcSourceMapCase = {
  name: 'swc-source-map-columns',
  description: 'should only reuse SWC results with matching column requirements',
  options(context) {
    return createSwcSourceMapOptions(context, 'cheap', 'cheap-module-source-map');
  },
  async build(context, cheap) {
    async function check(compiler, hits) {
      const stats = await runCompiler(compiler);
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo?.[`${compiler.compilerPath}|LoaderRunner`]).toEqual({
        hits,
        misses: 1 - hits,
        reused: hits,
        stores: 1 - hits,
      });
      const asset = stats.compilation.getAsset('main.js.map');
      return JSON.parse(asset.source.source().toString()).mappings;
    }

    const cheapMappings = await check(cheap, 0);
    const full = rspack(createSwcSourceMapOptions(context, 'full', 'source-map'));
    const reusedOptions = createSwcSourceMapOptions(context, 'reused', 'source-map');
    const reused = rspack(reusedOptions);
    try {
      const fullMappings = await check(full, 0);
      expect(fullMappings).not.toBe(cheapMappings);
      expect(await check(reused, 1)).toBe(fullMappings);
    } finally {
      await Promise.all([full, reused].map(closeCompiler));
    }
  },
};

export default [
  ...closeCases,
  readonlyCase,
  loaderLockRetry,
  sourceMapCase,
  loaderOptionsCase,
  swcSourceMapCase,
];
