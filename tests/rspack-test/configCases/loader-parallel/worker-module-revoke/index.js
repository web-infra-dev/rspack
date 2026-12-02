import value from './lib.js';

it('should revoke worker module handle after loader completes', () => {
  expect(value).toBe(true);
});
