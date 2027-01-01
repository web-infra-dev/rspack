const { next } = require('./mid');
const { other } = require('./side');

it('keeps the counter shared across separate factories', () => {
  expect([other(), next()]).toEqual([1, 2]);
});
