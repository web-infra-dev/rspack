import lib from './lib';
export function run() {
  function fromDefine() { HIDDEN; return lib; }
  function alternate() { return 'alternate'; }
  return typeof SELECT === 'function' ? SELECT() : SELECT;
}
export const typeName = typeof TYPED;
