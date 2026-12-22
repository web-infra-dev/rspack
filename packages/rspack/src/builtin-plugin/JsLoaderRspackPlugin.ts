import { BuiltinPluginName } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { createLoaderRunner } from '../loader-runner';
import {
  getCompilerThreadId,
  getWorkerCompilerOptions,
  useParallelLoaderV2,
} from '../loader-runner/parallel';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => ({
    runner: createLoaderRunner(compiler),
    threadId: getCompilerThreadId(),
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
  }),
  /* Not Inheretable */
  'thisCompilation',
);
