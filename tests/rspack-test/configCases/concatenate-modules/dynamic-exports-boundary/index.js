const api = require('./barrel');

it('keeps a nested group below a dynamic export boundary', () => {
  expect(api.calculate(3)).toBe(8);
  expect(api.extra).toBe(42);
});
