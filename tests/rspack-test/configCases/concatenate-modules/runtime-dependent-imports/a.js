import { price, sale } from './price';

it('uses the shared calculation and the discount in entry a', () => {
  expect(price(100)).toBe(110);
  expect(sale(100)).toBe(90);
});
