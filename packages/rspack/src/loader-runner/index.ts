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
  formatDiagnostic,
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  JsLoaderState,
  type RawResolveOptionsWithDependencyType,
} from '@rspack/binding';

import { commitBuildInfoToRust } from '../BuildInfo';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { Diagnostic, LoaderContext } from '../config/adapterRuleUse';
import { NormalModule } from '../NormalModule';
import { JavaScriptTracer } from '../trace';
import {
  assertCloneableBuildInfo,
  readAdditionalData,
  writeAdditionalData,
} from './parallel';
import {
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  LoaderResolverCache,
  normalizeExecutionError,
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
      importModuleNative(
        request,
        layer,
        publicPath,
        baseUri,
        originalModule,
        originalModuleContext,
        callback,
      ) {
        context.importModule(
          request,
          layer,
          publicPath,
          baseUri,
          originalModule,
          originalModuleContext,
          callback,
        );
      },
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
      const d = Object.assign({}, diagnostic, {
        message:
          diagnostic.severity === 'warning'
            ? `ModuleWarning: ${diagnostic.message}`
            : `ModuleError: ${diagnostic.message}`,
        moduleIdentifier: inputs._module.identifier(),
      });
      compiler._lastCompilation!.__internal__pushDiagnostic(
        formatDiagnostic(d),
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
    onLoaderStart: traceData
      ? (currentLoaderObject) => {
          const loaderName = extractLoaderName(currentLoaderObject.request);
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

  const nextParallelLoader =
    loaderState === JsLoaderState.Pitching
      ? loaders.find((loader) => Boolean(loader.parallel))
      : loaders
          .slice(0, loaderChainStart)
          .find((loader) => Boolean(loader.parallel));
  if (compiler.options?.cache || nextParallelLoader) {
    try {
      commitBuildInfoToRust(inputs._module, (buildInfo) => {
        if (!effects.error && nextParallelLoader) {
          assertCloneableBuildInfo(
            buildInfo as unknown as Record<string, unknown>,
            nextParallelLoader.request,
          );
        }
      });
    } catch (error) {
      effects.error = normalizeExecutionError(error);
    }
  }

  const dependencies = getDependencies();
  if (dependencies) {
    state.addedDependencies = dependencies.added;
    state.removedDependencies = dependencies.removed;
  }
  return { state, effects };
}
