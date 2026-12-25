import { price } from './price';

it('uses the shared calculation in entry b', () => {
  expect(price(200)).toBe(220);
});
