import { price } from './price';

if (price(10) !== 11) {
  throw new Error('The original group was split during initialization');
}

export function add(a, b) {
  return a + b;
}
