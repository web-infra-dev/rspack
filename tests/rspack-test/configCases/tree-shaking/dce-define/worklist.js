export function disabled() {
  function a() { return b(); }
  const b = () => new C().load();
  class C {
    load() { return import('./missing-disabled'); }
  }
  function recursive() { return recursive(); }
  if (FLAG) return a();
  return 42;
}

export function enabled() {
  if (!FLAG) return a();
  function a() { return b(); }
  function b() { return c(); }
  function c() { return import('./from-define.js'); }
}

function unusedCaller() {
  require('./missing-caller');
  return middle();
}
function middle() { return leaf(); }
const leaf = () => 42;
export { middle };

// The initializer must not run even when a live closure reads the binding.
export function afterJump() {
  return read;
  const hidden = require('./missing-after-jump');
  function read() { return hidden; }
}

export function deadEval() {
  function unused() { return eval('target()'); }
  function target() { return import('./missing-eval'); }
  return 42;
}
