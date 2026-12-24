import { price } from './price';

// Read the hoisted binding while the other module is still initializing.
if (price(10) !== 11) {
  throw new Error('Unexpected price during initialization');
}

export function tax(v) {
  return v / 10;
}
