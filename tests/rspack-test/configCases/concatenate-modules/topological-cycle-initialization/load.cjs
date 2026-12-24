const { run } = require('./parent');

it('initializes the complete cycle in each copy of parent', () => {
  expect(run(200)).toBe(220);
});
