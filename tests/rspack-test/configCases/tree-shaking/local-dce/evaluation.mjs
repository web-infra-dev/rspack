export function evaluate() {
  function throughEval() { return 5; }
  return eval('throughEval()');
}
