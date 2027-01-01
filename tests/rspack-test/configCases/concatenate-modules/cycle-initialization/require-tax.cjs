const { tax } = require('./tax');

it('can load the cycle through the public tax factory', () => {
  expect(tax(200)).toBe(20);
});
