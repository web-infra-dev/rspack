import { tax } from './tax';
import { discount } from './discount';

export function price(value) {
  return value + tax(value);
}

export function sale(value) {
  return price(value) - discount(value);
}
