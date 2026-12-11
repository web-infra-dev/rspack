export function outer() {
  function used(x = require('./missing-default')) {
    return x || import('./missing-async');
  }
  return used;
}
it('keeps the referenced local declaration', () => {
  expect(typeof outer()).toBe('function');
});
