import { BuiltinPluginName } from '@rspack/binding';

import { createSwcNextTaskRunner } from '../builtin-loader/swc-next/worker';
import type { Compiler } from '../Compiler';
import { createLoaderRunner } from '../loader-runner';
import {
  getWorkerCompilerOptions,
  useParallelLoaderV2,
} from '../loader-runner/parallel';
import { isWasmBinding } from '../loader-runner/utils';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => ({
    runner: createLoaderRunner(compiler),
    // Read lazily when creating the native JsCompiler so defaulted and
    // plugin-mutated `compiler.options` fields are included.
    get parallelMode() {
      return useParallelLoaderV2() ? 2 : 1;
    },
    get workerOptionsSerialized() {
      return useParallelLoaderV2()
        ? getWorkerCompilerOptions(compiler).serialized
        : undefined;
    },
    get swcNextRunner() {
      return IS_BROWSER || isWasmBinding()
        ? createSwcNextTaskRunner(compiler)
        : undefined;
    },
  }),
  /* Not Inheretable */
  'thisCompilation',
);
