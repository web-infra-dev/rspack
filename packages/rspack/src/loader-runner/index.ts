/**
 * The following code is modified based on
 * https://github.com/webpack/loader-runner
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/loader-runner/blob/main/LICENSE
 */
import {
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  JsLoaderState,
  type RawResolveOptionsWithDependencyType,
} from '@rspack/binding';

import { commitCustomFieldsToRust } from '../BuildInfo';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { Diagnostic, LoaderContext } from '../config/adapterRuleUse';
import { NormalModule } from '../NormalModule';
import { JavaScriptTracer } from '../trace';
import { isNil } from '../util';
import { MODULE_BUILD_INFO_SYMBOL } from '../util/symbols';
import {
  assertCloneableBuildInfo,
  readAdditionalData,
  useParallelLoaderV2,
  writeAdditionalData,
} from './parallel';
import { createParallelV1Executor } from './parallel-v1';
import {
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  LoaderResolverCache,
  normalizeExecutionError,
  pushFormattedDiagnostic,
} from './shared';
import { extractLoaderName, loadLoader } from './utils';

export { LoaderObject };

const LOADER_PROCESS_NAME = 'Loader Analysis';

export function createLoaderRunner(compiler: Compiler) {
  return runLoaders.bind(null, compiler, new LoaderResolverCache());
}

export async function runLoaders(
  compiler: Compiler,
  resolverCache: LoaderResolverCache,
  { inputs, state, context }: JsLoaderRunRequest,
): Promise<JsLoaderRunResult> {
  const effects: JsLoaderRunEffects = {};
  const { hot, resource, loaderState, loaderChainStart, loaderChainEnd } =
    inputs;
  const pitch = loaderState === JsLoaderState.Pitching;

  const traceData = JavaScriptTracer.isEnabled()
    ? {
        uuid: JavaScriptTracer.uuid(),
        args: {
          is_pitch: pitch,
          resource: resource,
        },
      }
    : undefined;

  if (traceData) {
    JavaScriptTracer.startAsync({
      name: 'run_js_loaders',
      processName: LOADER_PROCESS_NAME,
      uuid: traceData.uuid,
      ph: 'b',
      args: traceData.args,
    });
  }
  /// Construct `loaderContext`
  const loaderContext = {} as LoaderContext;
  const resolveIdent = (ident: string) => {
    if (!compiler.__internal__ruleSet.references.has(ident)) {
      throw new Error('Invalid ident is provided by referenced loader');
    }
    return compiler.__internal__ruleSet.references.get(ident) as
      LoaderObjectOptions | undefined;
  };
  const loaders = inputs.loaders.map(
    (descriptor, index) =>
      new LoaderObject(descriptor, state.items[index], {
        parseCache: compiler._lastCompilation,
        resolveIdent,
      }),
  );

  const getNativeResolver = (options?: RawResolveOptionsWithDependencyType) =>
    context.getResolver(options);

  const { getDependencies } = initCommonLoaderContext(
    loaderContext,
    loaderContext,
    {
      resource,
      hot,
      mode: compiler.options.mode,
      sourceMap: inputs._module.useSourceMap,
      rootContext: compiler.context,
      loaderOptions: compiler.options.loader,
      loaders,
      state,
      effects,
      getResolver(options) {
        return resolverCache.get(getNativeResolver, options);
      },
      importModuleNative: (...args) => context.importModule(...args),
      takeModuleExecutionResult(id, callback) {
        const res = compiler.__internal__takeModuleExecutionResult(id);
        if (res && !res.ok && res.error != null) {
          callback(res.error);
        } else {
          callback(null, res?.ok ? res.exports : undefined);
        }
      },
      getModuleIdentifier: () => loaderContext._module.identifier(),
      getHashFunction: () =>
        compiler._lastCompilation!.outputOptions.hashFunction!,
      pathCacheRoot: compiler.root,
      sourceMapRoot: compiler,
      onImportTraceStart: traceData
        ? () => {
            JavaScriptTracer.startAsync({
              name: 'importModule',
              processName: LOADER_PROCESS_NAME,
              uuid: traceData.uuid,
              args: traceData.args,
            });
          }
        : undefined,
      onImportTraceEnd: traceData
        ? () => {
            JavaScriptTracer.endAsync({
              name: 'importModule',
              processName: LOADER_PROCESS_NAME,
              uuid: traceData.uuid,
              args: traceData.args,
            });
          }
        : undefined,
    },
  );

  loaderContext.getLogger = function getLogger(name) {
    return compiler._lastCompilation!.getLogger(
      [name, resource].filter(Boolean).join('|'),
    );
  };
  loaderContext.fs = compiler.inputFileSystem!;
  loaderContext.experiments = {
    emitDiagnostic: (diagnostic: Diagnostic) => {
      pushFormattedDiagnostic(
        compiler._lastCompilation!,
        diagnostic,
        inputs._module.identifier(),
      );
    },
  };

  loaderContext._compiler = compiler;
  loaderContext._compilation = compiler._lastCompilation!;
  loaderContext._module = inputs._module;

  let compilation: Compilation | undefined = compiler._lastCompilation;
  let step = 0;
  while (compilation) {
    NormalModule.getCompilationHooks(compilation).loader.call(
      loaderContext,
      loaderContext._module,
    );
    compilation = compilation.compiler.parentCompilation;
    step++;
    if (step > 1000) {
      throw Error(
        'Too many nested child compiler, exceeded max limitation 1000',
      );
    }
  }
  getDependencies()?.mergeChanges();

  const parallelV1 =
    !IS_BROWSER &&
    !useParallelLoaderV2() &&
    loaders.some((loader) => loader.parallel)
      ? createParallelV1Executor({
          compiler,
          loaderContext,
          loaderState,
          loaderChainStart,
          loaderChainEnd,
        })
      : undefined;

  await executeLoaderChain({
    target: loaderContext,
    receiver: loaderContext,
    state,
    effects,
    loaderState,
    loaderChainStart,
    loaderChainEnd,
    getDependencies,
    loadLoader: (loaderObject) => loadLoader(loaderObject, compiler),
    readAdditionalData,
    writeAdditionalData: (runState, value) =>
      writeAdditionalData(
        runState,
        value,
        inputs.additionalDataNeedsSerialization ? 'main-serialized' : 'main',
      ),
    shouldMarkExecuted: parallelV1?.shouldMarkExecuted,
    executeLoader: parallelV1?.executeLoader,
    onLoaderStart: traceData
      ? (loader) => {
          const loaderName = extractLoaderName(loader.request);
          JavaScriptTracer.startAsync({
            name: loaderName,
            trackName: loaderName,
            processName: LOADER_PROCESS_NAME,
            uuid: traceData.uuid,
            args: traceData.args,
          });
          return loaderName;
        }
      : undefined,
    onLoaderEnd: traceData
      ? (loaderName) => {
          JavaScriptTracer.endAsync({
            name: loaderName!,
            trackName: loaderName!,
            processName: LOADER_PROCESS_NAME,
            uuid: traceData.uuid,
            args: traceData.args,
          });
        }
      : undefined,
  });
  if (traceData) {
    JavaScriptTracer.endAsync({
      name: 'run_js_loaders',
      uuid: traceData.uuid,
      args: traceData.args,
    });
  }

  if (Object.hasOwn(inputs._module, MODULE_BUILD_INFO_SYMBOL)) {
    const remainingLoaders =
      loaderState === JsLoaderState.Pitching
        ? !isNil(state.content)
          ? loaders.slice(0, Math.max(0, state.loaderIndex))
          : loaders
        : loaders.slice(0, loaderChainStart);
    const nextParallelLoader =
      IS_BROWSER || parallelV1
        ? undefined
        : remainingLoaders.find((loader) => Boolean(loader.parallel));
    if (nextParallelLoader) {
      try {
        if (!effects.error) {
          assertCloneableBuildInfo(
            inputs._module.buildInfo as unknown as Record<string, unknown>,
            nextParallelLoader.request,
          );
        }
        commitCustomFieldsToRust(inputs._module.buildInfo, true);
      } catch (error) {
        if (!effects.error) {
          effects.error = normalizeExecutionError(error);
        }
      }
    } else if (compiler.options?.cache) {
      commitCustomFieldsToRust(inputs._module.buildInfo, false);
    }
  }

  const dependencies = getDependencies();
  if (dependencies) {
    state.addedDependencies = dependencies.added;
    state.removedDependencies = dependencies.removed;
  }
  return { state, effects };
}
