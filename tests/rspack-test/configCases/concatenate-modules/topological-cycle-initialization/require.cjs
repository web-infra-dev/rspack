const { tax } = require('./tax');

it('keeps the other entry independent', () => {
  expect(tax(200)).toBe(20);
});
