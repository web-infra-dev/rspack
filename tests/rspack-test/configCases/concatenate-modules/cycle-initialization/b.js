import { price } from './price';

it('uses tax only through price', () => {
  expect(price(200)).toBe(220);
});
