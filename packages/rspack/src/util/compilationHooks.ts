import type { Compilation } from '../Compilation';
import { COMPILATION_HOOKS_MAP_SYMBOL } from './symbols';

export const getOrCreateCompilationHooks = <T>(
  compilation: Compilation,
  key: object,
  createHooks: () => T,
): T => {
  const compilationHooksMap = compilation[COMPILATION_HOOKS_MAP_SYMBOL];
  let hooks = compilationHooksMap.get(key) as T | undefined;
  if (hooks === undefined) {
    hooks = createHooks();
    compilationHooksMap.set(key, hooks);
  }
  return hooks;
};
