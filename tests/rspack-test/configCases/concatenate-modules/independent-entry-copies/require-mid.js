const { next } = require('./mid');

it('retains a factory for the CommonJS consumer', () => {
  expect(next()).toBe(1);
});
