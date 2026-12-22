import { BuiltinPluginName } from '@rspack/binding';

import type { Compiler, WasmLoadingType } from '../exports';
import { create } from './base';

const EnableWasmLoadingPluginInner = create(
  BuiltinPluginName.EnableWasmLoadingPlugin,
  (type: string): string => type,
);

const enabledTypes: WeakMap<Compiler, Set<string>> = new WeakMap();

const getEnabledTypes = (compiler: Compiler): Set<string> => {
  let set = enabledTypes.get(compiler);
  if (set === undefined) {
    set = new Set();
    enabledTypes.set(compiler, set);
  }
  return set;
};

export class EnableWasmLoadingPlugin extends EnableWasmLoadingPluginInner {
  static setEnabled(compiler: Compiler, type: WasmLoadingType) {
    getEnabledTypes(compiler).add(type);
  }

  static checkEnabled(compiler: Compiler, type: WasmLoadingType) {
    if (!getEnabledTypes(compiler).has(type)) {
      throw new Error(
        [
          `Wasm loading type "${type}" is not enabled.`,
          'EnableWasmLoadingPlugin need to be used to enable this type of wasm loading.',
          'This usually happens through the "output.enabledWasmLoadingTypes" option.',
          'If you are using a function as entry which sets "wasmLoading", you need to add all potential wasm loading types to "output.enabledWasmLoadingTypes".',
          `These types are enabled: ${Array.from(
            getEnabledTypes(compiler),
          ).join(', ')}`,
        ].join(' '),
      );
    }
  }

  override apply(compiler: Compiler): void {
    const [type] = this._args;
    const enabled = getEnabledTypes(compiler);
    if (enabled.has(type)) return;
    enabled.add(type);
    super.apply(compiler);
  }
}
