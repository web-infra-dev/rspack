import { BuiltinPluginName, type JsLoaderRunRequest } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { runLoaders } from '../loader-runner';
import {
  getCompilerThreadId,
  reportUnserializableCompilerLoaderOptions,
  serializeCompilerLoaderOptionsForParallel,
} from '../loader-runner/service';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => {
    return {
      runner: (request: JsLoaderRunRequest) => runLoaders(compiler, request),
      threadId: getCompilerThreadId(),
      get experimentsCss() {
        return compiler.options.experiments.css;
      },
      // Read lazily when creating the native JsCompiler so defaulted and
      // plugin-mutated `compiler.options.loader` fields are included.
      get loaderOptionsSerialized() {
        const { serialized, unserializableKeys, error } =
          serializeCompilerLoaderOptionsForParallel(compiler.options.loader);
        if (unserializableKeys?.length) {
          reportUnserializableCompilerLoaderOptions(
            compiler,
            unserializableKeys,
            error,
          );
        }
        return serialized;
      },
    };
  },
  /* Not Inheretable */
  'thisCompilation',
);
