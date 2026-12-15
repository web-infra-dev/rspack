export function run() {
  function unused() {
    if (DEBUG) return skipped;
    return provided(import('./missing-dynamic.mjs'));
  }
  function shadow(skipped) { return skipped; }
  const flag = DEBUG;
  if (flag || env /* mode */ .mode !== 'production') unused();
  if (COUNT + 1 !== 17) return import('./missing-number.mjs');
  return env.mode + marker();
}

function marker() { return 42; }

export function shadow(DEBUG, env) {
  if (DEBUG) return env.mode;
  return COUNT;
}
