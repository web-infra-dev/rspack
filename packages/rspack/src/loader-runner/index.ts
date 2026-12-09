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
  importModule,
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  JsLoaderState,
} from '@rspack/binding';

import { commitBuildInfoToRust } from '../BuildInfo';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import {
  type Diagnostic,
  isUseSimpleSourceMap,
  type LoaderContext,
} from '../config/adapterRuleUse';
import { NormalModule } from '../NormalModule';
import { JavaScriptTracer } from '../trace';
import { createHash } from '../util/createHash';
import { absolutify, contextify } from '../util/identifier';
import { memoize } from '../util/memoize';
import {
  assertCloneableBuildInfo,
  readAdditionalData,
  writeMainAdditionalData,
} from './service';
import {
  createEmittedFileSource,
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  normalizeExecutionError,
} from './shared';
import { extractLoaderName, loadLoader } from './utils';

export { LoaderObject };

const LOADER_PROCESS_NAME = 'Loader Analysis';

export async function runLoaders(
  compiler: Compiler,
  { inputs, state }: JsLoaderRunRequest,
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

  const getResolver = memoize(() => {
    return compiler._lastCompilation!.resolverFactory.get('normal');
  });

  const { contextDirectory, getDependencies } = initCommonLoaderContext(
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
        const resolver = getResolver();
        return options ? resolver.withOptions(options) : resolver;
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
        if (!inputs.moduleExecutor) {
          callback(
            new Error('Module executor is not available for this loader run'),
          );
          return;
        }
        importModule(
          inputs.moduleExecutor,
          request,
          layer,
          publicPath,
          baseUri,
          originalModule,
          originalModuleContext,
          callback,
        );
      },
      takeModuleExecutionResult(id) {
        return compiler.__internal__takeModuleExecutionResult(id);
      },
      getModuleIdentifier: () => loaderContext._module.identifier(),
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
  loaderContext.emitFile = function emitFile(
    name,
    content,
    sourceMap?,
    assetInfo?,
  ) {
    const simpleSourceMap = Boolean(
      compiler.options.devtool &&
      isUseSimpleSourceMap(compiler.options.devtool),
    );
    const source = createEmittedFileSource(
      name,
      content,
      sourceMap,
      contextDirectory,
      loaderContext.sourceMap,
      simpleSourceMap,
      compiler,
    );
    loaderContext._module.emitFile(name, source!, assetInfo);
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

  const getAbsolutify = memoize(() => absolutify.bindCache(compiler.root));
  const getAbsolutifyInContext = memoize(() =>
    absolutify.bindContextCache(contextDirectory!, compiler.root),
  );
  const getContextify = memoize(() => contextify.bindCache(compiler.root));
  const getContextifyInContext = memoize(() =>
    contextify.bindContextCache(contextDirectory!, compiler.root),
  );

  loaderContext.utils = {
    absolutify: (context, request) => {
      return context === contextDirectory
        ? getAbsolutifyInContext()(request)
        : getAbsolutify()(context, request);
    },
    contextify: (context, request) => {
      return context === contextDirectory
        ? getContextifyInContext()(request)
        : getContextify()(context, request);
    },
    createHash: (type) => {
      return createHash(
        type || compiler._lastCompilation!.outputOptions.hashFunction!,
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
      writeMainAdditionalData(
        runState,
        value,
        inputs.additionalDataNeedsSerialization,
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
