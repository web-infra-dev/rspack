import lib from './lib.js';

export function subject() {
  function unusedLocal(value = require('./missing-default')) {
    import('./missing-async');
    return lib + value;
  }
  globalThis.dceLog.push('subject');
  return 'surviving statement';
}
