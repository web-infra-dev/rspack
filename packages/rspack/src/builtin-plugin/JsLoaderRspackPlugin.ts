import { BuiltinPluginName, type JsLoaderRunRequest } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { runLoaders } from '../loader-runner';
import {
  getCompilerThreadId,
  getParallelLoaderPoolOwner,
  serializeCompilerLoaderOptionsForParallel,
} from '../loader-runner/service';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => {
    let compilerLoaderOptions:
      { serialized?: Buffer; error?: string } | undefined;
    const getCompilerLoaderOptions = () =>
      (compilerLoaderOptions ??= serializeCompilerLoaderOptionsForParallel(
        compiler.options.loader,
      ));
    return {
      runner: (request: JsLoaderRunRequest) => runLoaders(compiler, request),
      threadId: getCompilerThreadId(),
      get poolOwner() {
        return getParallelLoaderPoolOwner(compiler);
      },
      get experimentsCss() {
        return compiler.options.experiments.css;
      },
      // Read lazily when creating the native JsCompiler so defaulted and
      // plugin-mutated `compiler.options.loader` fields are included.
      get loaderOptionsSerialized() {
        return getCompilerLoaderOptions().serialized;
      },
      get loaderOptionsError() {
        return getCompilerLoaderOptions().error;
      },
    };
  },
  /* Not Inheretable */
  'thisCompilation',
);
