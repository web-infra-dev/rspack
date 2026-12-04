import { BuiltinPluginName, type JsLoaderContext } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { runLoaders } from '../loader-runner';
import { getCompilerThreadId } from '../loader-runner/service';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => ({
    runner: (context: JsLoaderContext) => runLoaders(compiler, context),
    threadId: getCompilerThreadId(),
  }),
  /* Not Inheretable */
  'thisCompilation',
);
