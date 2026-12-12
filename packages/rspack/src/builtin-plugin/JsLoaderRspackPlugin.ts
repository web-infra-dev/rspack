import { BuiltinPluginName } from '@rspack/binding';

import type { Compiler } from '../Compiler';
import { createLoaderRunner } from '../loader-runner';
import { create } from './base';

export const JsLoaderRspackPlugin = create(
  BuiltinPluginName.JsLoaderRspackPlugin,
  (compiler: Compiler) => createLoaderRunner(compiler),
  /* Not Inheretable */
  'thisCompilation',
);
