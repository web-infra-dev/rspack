import { fraction } from './fraction';
import { total } from './total';
import { left } from './left';
import { right } from './right';
import { middle } from './middle';

// After left/right and middle/total are pinned, rate and fraction still cycle.
export function rate(v) {
  return v < 0 ? left(1) + right(2) + middle(3) + total(4) : fraction(v);
}
