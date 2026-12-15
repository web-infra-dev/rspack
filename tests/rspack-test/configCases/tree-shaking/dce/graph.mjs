// Neither the module-level chain nor the cycle has an observable root.
function foo() { return import('./missing-heavy'); }
function bar() { foo(); }
function first() { second(); }
function second() { first(); return require('./missing-cycle'); }

function helper(n) { return n ? recurse(n - 1) : 42; }
function recurse(n) { return helper(n); }
export { recurse as exported };

export default function defaultEntry() {
  function leaf() { return import('./missing-nested'); }
  function middle() { return () => leaf(); }
  function root(value = middle()) { return value; }
  function unusedEval() { return eval('root()'); }

  function used() { return 7; }
  function live(callback = () => used()) { return callback(); }
  return live();
}

export function nested() {
  function outer() { return inner; }
  function inner() { return () => outer; }
  function unrelated() { return import('./missing-unrelated'); }
  return outer()()() === outer;
}
