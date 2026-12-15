import lib from './lib';
export function run() {
  function fromDefine() { HIDDEN; return lib; }
  function unusedProvider() { return UNUSED; }
  function alternate() { return 'alternate'; }
  return typeof SELECT === 'function' ? SELECT() : SELECT;
}
export const typeName = typeof TYPED;

export function feature() {
  function enabled() { return 42; }
  const flag = FEATURE;
  if (flag) return enabled();
  return 0;
}
