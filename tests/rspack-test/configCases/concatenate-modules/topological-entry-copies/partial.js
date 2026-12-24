const { next } = require('./mid');
const { increment } = require('./counter');

it('keeps the shared counter when only one copy of mid could absorb it', () => {
  expect([next(), increment()]).toEqual([1, 2]);
});
