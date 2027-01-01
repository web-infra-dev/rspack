const { price } = require('./price');

it('preserves the cycle while price initializes', () => {
  expect(price(100)).toBe(110);
});
