const { run } = require('./parent');

it('initializes the cycle when parent is required', () => {
  expect(run(200)).toBe(220);
});
