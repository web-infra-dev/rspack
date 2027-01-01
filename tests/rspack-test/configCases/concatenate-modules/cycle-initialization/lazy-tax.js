import { price } from './price';

export function tax(v) {
  return v < 0 ? price(1) : v / 10;
}
