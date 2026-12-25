import { price, sale } from './price';

it('uses tax in both price and sale', () => {
  expect(price(100)).toBe(110);
  expect(sale(100)).toBe(90);
});
