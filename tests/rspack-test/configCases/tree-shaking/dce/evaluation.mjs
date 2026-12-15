export function evaluate() {
  function throughEval() { return 5; }
  return (eval)('throughEval()');
}

export function noEvalHere() {
  function unused() { return require('./missing-sibling'); }
  return 6;
}

export function reachableEval() {
  function indirectTarget() { return 9; }
  function invoked() { return eval('indirectTarget()'); }
  return invoked();
}

export function indirectEval() {
  function unused() { return import('./missing-indirect'); }
  return (0, eval)('3') + eval?.('4');
}

export function evalBindings() {
  const value = 6;
  class Visible { get() { return value; } }
  const build = () => new Visible().get();
  return eval('build()');
}

export function evalBeforeDeclaration() {
  const outer = 7;
  function invoked() {
    return eval('indirectTarget()');
    function indirectTarget() { return outer + 2; }
  }
  return invoked();
}
