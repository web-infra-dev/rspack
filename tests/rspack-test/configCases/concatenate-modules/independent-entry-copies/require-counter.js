const { next } = require('./mid');
const { increment } = require('./counter');

it('uses one counter for direct and indirect require calls', () => {
  expect([next(), increment()]).toEqual([1, 2]);
});
