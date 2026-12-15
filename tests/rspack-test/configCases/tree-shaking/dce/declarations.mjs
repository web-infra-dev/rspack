function foo() { return import('./missing-arrow'); }
const bar = () => foo();

class Unused {
  field = import('./missing-instance-field');
  method() { return import('./missing-class'); }
}
const make = () => new Unused();

export function mixed() {
  const first = () => import('./missing-first'), kept = 1, last = function () {
    return import('./missing-last');
  };
  let a = 2, b = () => import('./missing-middle'), alsoDead = b, c = 3;
  const dead = () => import('./missing-all'), alias = dead;
  var d = () => import('./missing-var'), e = 4;
  const recursive = () => new Loop();
  class Loop {
    method() { recursive(); return import('./missing-loop'); }
  }
  const wrapper = { recursive };
  const array = [() => import('./missing-array')];
  (() => import('./missing-expression'));
  return kept + a + c + e;
}

export function branches() {
  function discarded() { return import('./missing-branch'); }
  if ('production' === 'development') discarded();
  false && discarded();
  true || discarded();
  switch (1) {
    case 2: discarded();
  }
  const disabled = 1 === 2;
  if (disabled) discarded();
  disabled && discarded();
  return disabled ? discarded() : 42;
}

export function effects() {
  const log = [];
  const unused = log.push('init');
  class WithEffects {
    static field = log.push('static');
    static { log.push('block'); }
    [log.push('key')]() {}
  }
  const obj = { get x() { log.push('getter'); } };
  const read = obj.x;
  const { x } = obj;
  return log;
}

export function tdz() {
  const before = later;
  const later = 42;
}

export function live() {
  class Box { value = 21; }
  const build = () => new Box();
  const read = () => build().value;
  return read() * 2;
}

export function annotated() {
  function factory() { return import('./missing-pure'); }
  const result = /*#__PURE__*/ factory();
  const fromConstant = false ? import('./missing-conditional') : () => result;
  return 7;
}

export function switchTDZ(key) {
  switch (key) {
    case 0:
      const earlier = 1;
      return earlier;
    case 1:
      const read = earlier;
      return 2;
  }
}
