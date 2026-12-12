import lib from './lib.js';

export function subject() {
  function unusedLocal(value = require('./missing-default')) {
    import('./missing-async');
    return lib + value;
  }
  globalThis.localDceLog.push('subject');
  return 'surviving statement';
}
