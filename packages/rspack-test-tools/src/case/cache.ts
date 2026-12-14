import path from 'node:path';
import {
  rspack,
  type RspackOptions,
  type StatsCompilation,
} from '@rspack/core';
import fs from 'fs-extra';
import { isJavaScript, RSPACK_CONFIG_FILES } from '../helper';
import { getCacheStats } from '../helper/cache';
import { HotUpdatePlugin } from '../helper/hot-update';
import { checkArrayExpectation } from '../helper/legacy/checkArrayExpectation';
import { NodeRunner } from '../runner';
import { BasicCaseCreator } from '../test/creator';
import type { ITestContext, ITestEnv, ITestProcessor } from '../type';
import { afterExecute, build, check, compiler, config, run } from './common';
import { cachedStats } from './runner';

type TTarget = RspackOptions['target'];

interface CacheState {
  compilerIndex: number;
  nextStart: (advance?: boolean) => Promise<StatsCompilation>;
  nextHmr: (module: any, options?: any) => Promise<StatsCompilation>;
}

function createCacheProcessor(
  name: string,
  src: string,
  temp: string,
  target: TTarget,
): ITestProcessor {
  const compileTemp = path.join(temp, 'src');
  const updatePlugin = new HotUpdatePlugin(src, compileTemp);
  const base: ITestProcessor = {
    config: async (context) => {
      context
        .getCompiler()
        .setOptions(
          await generateOptions(context, compileTemp, target, updatePlugin),
        );
    },
    compiler: async (context) => {
      await compiler(context, name);
    },
    build: async (context) => {
      await build(context, name);
    },
    run: async (env, context) => {
      await run(env, context, name, (context) =>
        findBundle(name, target, context),
      );
    },
    check: async (env, context) => {
      await check(env, context, name);
    },
    after: async (context) => {
      await afterExecute(context, name);
    },
  };
  let buildIndex = 0;
  let testEnv: ITestEnv;

  const checkCache = (env: ITestEnv, context: ITestContext) => {
    const stats = context.getCompiler().getStats()!;
    const cacheStats = getCacheStats(stats);
    fs.outputJsonSync(
      context.getTemp(`cache-stats/${buildIndex}.json`)!,
      cacheStats,
      { spaces: 2 },
    );
    env
      .expect(JSON.stringify(cacheStats, null, 2))
      .toMatchFileSnapshotSync(
        path.join(src, '__snapshots__', `cache-stats-${buildIndex}.txt`),
      );
  };

  return {
    before: async (context) => {
      await updatePlugin.initialize();
      const state: CacheState = {
        compilerIndex: 0,
        nextStart: async (advance = true) => {
          const env = testEnv;
          if (state.compilerIndex >= 100) {
            throw new Error('NEXT_START has been called more than 100 times');
          }
          const manager = context.getCompiler();
          // close() flushes the filesystem cache before a fresh compiler reads it.
          await manager.close();
          const advanceUpdate =
            advance &&
            updatePlugin.getUpdateIndex() + 1 < updatePlugin.getTotalUpdates();
          if (advanceUpdate) await updatePlugin.goNext();
          state.compilerIndex++;
          buildIndex++;
          manager.createCompiler();
          await manager.build();
          const jsonStats = await checkRestart(env, context, advanceUpdate);
          checkCache(env, context);

          // Every restart needs fresh runners, including every child of a MultiCompiler.
          context.setValue('modules', []);
          context.setValue('runned', new Set<string>());
          context.setValue('multiFileIndexMap', {});
          env.it(
            `NEXT_START run with compilerIndex==${state.compilerIndex}`,
            async () => {
              await base.run(createRuntimeEnv(env), context);
            },
          );
          return jsonStats;
        },
        nextHmr: async (module, options) => {
          const env = testEnv;
          await updatePlugin.goNext();
          buildIndex++;
          await context.getCompiler().build();
          const jsonStats = await checkRestart(env, context, true);
          checkCache(env, context);
          const updatedModules = await module.hot.check(options || true);
          if (!updatedModules) throw new Error('No update available');
          return jsonStats;
        },
      };
      context.setValue('cacheState', state);
      await base.before?.(context);
    },
    config: async (context) => {
      await base.config(context);
      configureCache(context, temp);
    },
    compiler: base.compiler,
    build: base.build,
    run: async (env, context) => {
      testEnv = env;
      await base.run(createRuntimeEnv(env), context);
    },
    check: async (env, context) => {
      await base.check(env, context);
      testEnv = env;
      if (!context.getCompiler().getStats()) return;
      checkCache(env, context);
      // Bundle tests run after processor.check(). Queue this after their tests
      // so explicit NEXT_START calls take precedence over the automatic restart.
      env.it('should restore the persistent cache on restart', async () => {
        const state = context.getValue<CacheState>('cacheState')!;
        if (state.compilerIndex === 0) await state.nextStart(false);
      });
    },
    after: base.after,
    afterAll: () => {
      const updateIndex = updatePlugin.getUpdateIndex();
      const totalUpdates = updatePlugin.getTotalUpdates();
      if (updateIndex + 1 !== totalUpdates) {
        throw new Error(
          `Should run all hot steps (${updateIndex + 1} / ${totalUpdates}): ${name}`,
        );
      }
    },
  };

  async function checkRestart(
    env: ITestEnv,
    context: ITestContext,
    advance: boolean,
  ) {
    const manager = context.getCompiler();
    const stats = manager.getStats()!;
    if (!advance) {
      await base.check(env, context);
    }
    const jsonStats = stats.toJson({
      assets: true,
      chunks: true,
      chunkModules: true,
      modules: true,
      entrypoints: true,
      chunkGroups: true,
    });
    if (advance) {
      const updateIndex = updatePlugin.getUpdateIndex();
      for (const kind of ['error', 'warning'] as const) {
        await checkArrayExpectation(
          src,
          jsonStats,
          kind,
          `${kind}s${updateIndex}`,
          kind === 'error' ? 'Error' : 'Warning',
          manager.getOptions(),
        );
      }
    }
    return jsonStats;
  }
}

const creators = new Map<string, BasicCaseCreator>();

export function createCacheCase(
  name: string,
  src: string,
  dist: string,
  target: TTarget,
  temp: string,
) {
  const key = JSON.stringify(target);
  let creator = creators.get(key);
  if (!creator) {
    creator = new BasicCaseCreator({
      clean: true,
      describe: true,
      target,
      steps: ({ name, src, temp }) => [
        createCacheProcessor(name, src, temp!, target),
      ],
      runner: {
        key: (context, name, file) => {
          const index =
            context.getValue<CacheState>('cacheState')!.compilerIndex;
          return `${name}:${index}`;
        },
        runner: (context, name, file, env) =>
          createRunner(context, name, file, env),
      },
      concurrent: true,
    });
    creators.set(key, creator);
  }
  creator.create(name, src, dist, temp);
}

function configureCache(context: ITestContext, temp: string) {
  const options = context.getCompiler().getOptions();
  const defaultPasses = {
    codeGeneration: true,
    module: true,
    devtool: true,
    loader: true,
    minimize: true,
    resolver: true,
  };
  for (const [index, config] of (Array.isArray(options)
    ? options
    : [options]
  ).entries()) {
    if (config.cache === false) continue;
    const cache = config.cache ?? { type: 'persistent' };
    const passes = (cache === true ? undefined : cache.passes) ?? defaultPasses;
    if (cache === true || cache.type !== 'persistent') {
      config.cache = { type: 'memory', passes };
      continue;
    }
    // Isolate persistent storage unless the case supplies its own path.
    config.cache = { ...cache, passes };
    if (
      cache.storage?.directory === undefined &&
      cache.storage?.location === undefined
    ) {
      config.cache.storage = {
        type: 'filesystem',
        directory: path.join(temp, '.cache', String(index)),
      };
    }
  }
}

async function generateOptions(
  context: ITestContext,
  temp: string,
  target: TTarget,
  updatePlugin: HotUpdatePlugin,
): Promise<RspackOptions> {
  let options = {
    context: temp,
    devtool: false,
    output: {
      path: context.getDist(),
      filename: 'bundle.js',
      chunkFilename: '[name].chunk.[fullhash].js',
      publicPath: 'https://test.cases/path/',
      library: { type: 'commonjs2' },
      bundlerInfo: {
        force: false,
      },
    },
    optimization: {
      moduleIds: 'named',
      emitOnErrors: true,
    },
    target,
  } as RspackOptions;

  options.plugins ??= [];
  options.plugins.push(new rspack.HotModuleReplacementPlugin());

  options = await config(
    context,
    'cacheCase',
    RSPACK_CONFIG_FILES.map((i) => path.resolve(temp, i)),
    options,
  );

  // overwrite
  if (!options.entry) {
    options.entry = './index.js';
  }

  // rewrite context to temp dir
  options.context = temp;
  options.module ??= {};
  for (const cssModuleType of ['css/auto', 'css/module', 'css'] as const) {
    options.module!.generator ??= {};
    options.module!.generator[cssModuleType] ??= {};
    options.module!.generator[cssModuleType]!.exportsOnly ??=
      target === 'async-node';
  }
  options.plugins ??= [];
  (options as RspackOptions).plugins!.push(updatePlugin);
  if (!global.printLogger) {
    options.infrastructureLogging = {
      level: 'error',
    };
  }

  return options;
}

function findBundle(
  name: string,
  target: TTarget,
  context: ITestContext,
): string[] {
  const files: string[] = [];
  const prefiles: string[] = [];
  const compiler = context.getCompiler();
  if (!compiler) throw new Error('Compiler should exists when find bundle');
  const stats = compiler.getStats();
  if (!stats) throw new Error('Stats should exists when find bundle');
  const info = stats.toJson({
    all: false,
    entrypoints: true,
  }) as StatsCompilation;
  if (target === 'web' || target === 'webworker') {
    for (const file of info.entrypoints!.main.assets!) {
      if (isJavaScript(file.name)) {
        files.push(file.name);
      } else {
        prefiles.push(file.name);
      }
    }
  } else {
    const assets = info.entrypoints!.main.assets!.filter((s) =>
      isJavaScript(s.name),
    );
    files.push(assets[assets.length - 1].name);
  }
  return [...prefiles, ...files];
}

function createRunner(
  context: ITestContext,
  name: string,
  file: string,
  env: ITestEnv,
) {
  const state = context.getValue<CacheState>('cacheState')!;
  const testConfig = context.getTestConfig();
  // Capture the generation for this runner; an old bundle may still finish
  // its assertions after awaiting NEXT_START.
  const compilerIndex = state.compilerIndex;
  const scopedConfig: typeof testConfig = {
    ...testConfig,
    moduleScope(ms, stats, options) {
      const scope = testConfig.moduleScope?.(ms, stats, options) || ms;
      scope.COMPILER_INDEX = compilerIndex;
      scope.NEXT_HMR = state.nextHmr;
      scope.NEXT_START = () => state.nextStart();
      return scope;
    },
  };
  return new NodeRunner({
    env,
    stats: cachedStats(context, name),
    cachable: false,
    name,
    runInNewContext: false,
    testConfig: scopedConfig,
    source: context.getSource(),
    dist: context.getDist(),
    compilerOptions: context.getCompiler().getOptions(),
  });
}

// Keep bundle hooks local to one compiler generation. Orchestration tests must
// not execute a case's beforeEach/afterEach, or accumulate hooks after a restart.
function createRuntimeEnv(env: ITestEnv): ITestEnv {
  type TestFn = (done?: (error?: Error) => void) => unknown;
  const before: TestFn[] = [];
  const after: TestFn[] = [];
  const execute = async (fn: TestFn) => {
    if (fn.length) {
      await new Promise<void>((resolve, reject) => {
        fn((error) => (error ? reject(error) : resolve()));
      });
    } else {
      await fn();
    }
  };
  return {
    ...env,
    beforeEach: (fn: TestFn) => {
      before.push(fn);
    },
    afterEach: (fn: TestFn) => {
      after.push(fn);
    },
    it: (name: string, fn: TestFn) => {
      env.it(name, async () => {
        for (const hook of before) await execute(hook);
        try {
          await execute(fn);
        } finally {
          for (const hook of after) await execute(hook);
        }
      });
    },
  };
}
