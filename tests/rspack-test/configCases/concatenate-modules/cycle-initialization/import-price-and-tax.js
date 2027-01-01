import { price } from './price';
import { tax } from './tax';

it('can also enter the cycle from both modules', () => {
  expect([price(100), tax(10)]).toEqual([110, 1]);
});
