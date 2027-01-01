import { price } from './price';

export function add(a, b) {
  return a < 0 ? price(-a) : a + b;
}
