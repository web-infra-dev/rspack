import { fraction } from './fraction';
import { total } from './total';
import { left } from './left';
import { right } from './right';
import { middle } from './middle';

// After splitting out left and right, middle and total are both public.
// rate is private to total, even though other also imports it.
if (total(10) !== 11) {
  throw new Error('Unexpected total during initialization');
}

export function rate(v) {
  return v < 0 ? left(1) + right(2) + middle(3) + total(4) : fraction(v);
}
