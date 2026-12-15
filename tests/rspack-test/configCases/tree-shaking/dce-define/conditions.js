export function branches() {
  function debug() { return import('./missing-debug'); }
  const dev = process.env.NODE_ENV !== 'production';
  const enabled = dev || FLAG;
  if (FLAG) debug();
  if (dev) debug();
  if (enabled) debug();
  if (typeof FEATURE !== 'undefined') debug();
  if (!OPTIONS.enabled) debug();
  return enabled ? debug() : 42;
}

export function shortCircuit() {
  function debug() { return import('./missing-short-circuit'); }
  const value = FLAG;
  const label = TEXT;
  return [value && debug(), label || debug(), value ?? debug(), 0 && debug()];
}

export function loops() {
  function debug() { return import('./missing-loop'); }
  const log = [];
  while (FLAG) {
    var fromWhile = debug();
  }
  for (log.push('init'); (FLAG); (debug())) {
    var fromFor = debug();
  }
  return [log, fromWhile, fromFor];
}

export function afterReturn() {
  function debug() { return import('./missing-after-return'); }
  return kept();
  debug();
  function kept() { return 7; }
}

export function shadowed(FLAG, process, FEATURE) {
  function debug() { return 42; }
  if (FLAG && process.env.NODE_ENV === 'test' && typeof FEATURE !== 'undefined') {
    return debug();
  }
  return 0;
}

export function sideEffects(log) {
  function debug() { log.push('debug'); }
  if ((log.push('test'), FLAG)) debug();
  return log;
}

export function controlFlow() {
  function debug() { return import('./missing-control-flow'); }
  const log = [];
  switch (process.env.NODE_ENV) {
    default:
      debug();
      break;
    case 'production':
      log.push('match');
    case 'other':
      log.push('fallthrough');
      break;
      debug();
    case 'development':
      debug();
  }
  for (let i = 0; i < 2; i++) {
    if (i === 0) continue;
    log.push(i);
    continue;
    debug();
  }
  if (!FLAG) return log;
  debug();
}

export function unknownCase(value, log) {
  switch ('test') {
    case (log.push('tested'), value):
      return 'matched';
    default:
      return 'default';
  }
}

export function lexicalAfterReturn() {
  if (!FLAG) return () => hidden;
  const { hidden } = require('./missing-after-return');
}

export function lexicalInSwitch() {
  switch (true) {
    case false:
      class Hidden extends require('./missing-class') {}
      break;
    case true:
      return () => Hidden;
    case require('./missing-case-test'):
      return 1;
  }
}

export function meta() {
  function debug() { return import('./missing-meta'); }
  if (import.meta.env.DEV) debug();
  return 42;
}

export function afterTry(flag) {
  function debug() { return import('./missing-after-try'); }
  try {
    if (flag) return 1;
    throw new Error();
  } catch {
    return 2;
  }
  debug();
  require('./missing-after-catch');
}

export function withFinally(log) {
  try {
    log.push('try');
  } finally {
    if (!FLAG) return 3;
  }
  return import('./missing-after-finally');
}

export function canContinue(flag) {
  try {
    if (flag) throw new Error();
    return 4;
  } catch {}
  return 5;
}
