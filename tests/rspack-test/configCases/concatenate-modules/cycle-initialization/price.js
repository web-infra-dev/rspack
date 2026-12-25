import { tax } from './tax';
import { add } from './add';

export function price(v) {
  return add(v, tax(v));
}

export function sale(v) {
  return v - tax(v);
}
