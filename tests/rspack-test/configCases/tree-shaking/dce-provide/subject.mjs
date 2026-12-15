export function subject() {
  function unused() {
    if (DEBUG) return skipped;
    if (false) return skipped;
    require('./missing-require.cjs');
    return first(import('./missing-import.js'));
  }
  const dead = () => tools.run(), answer = 42;
  class UnusedClass {
    read() {
      return last;
    }
  }
  function shadowed(skipped) {
    return skipped;
  }
  function unreachable() {
    return 1;
    return skipped;
  }
  if (DEBUG) unused();
  return [answer, tools.run(), first()];
  const afterReturn = () => skipped;
}
