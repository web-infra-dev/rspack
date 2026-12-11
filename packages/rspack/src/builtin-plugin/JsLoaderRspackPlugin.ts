import { BuiltinPluginName } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { createLoaderRunner } from '../loader-runner';
import {
  getCompilerThreadId,
  serializeWorkerCompilerOptions,
} from '../loader-runner/parallel';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => {
    let workerOptions: { serialized?: Buffer; error?: string } | undefined;
    const getWorkerOptions = () =>
      (workerOptions ??= serializeWorkerCompilerOptions(compiler));
    return {
      runner: createLoaderRunner(compiler),
      threadId: getCompilerThreadId(),
      // Read lazily when creating the native JsCompiler so defaulted and
      // plugin-mutated `compiler.options` fields are included.
      get workerOptionsSerialized() {
        return getWorkerOptions().serialized;
      },
      get workerOptionsError() {
        return getWorkerOptions().error;
      },
    };
  },
  /* Not Inheretable */
  'thisCompilation',
);
