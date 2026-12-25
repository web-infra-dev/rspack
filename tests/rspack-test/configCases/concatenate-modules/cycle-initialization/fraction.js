import { rate } from './rate';

if (rate(10) !== 1) {
  throw new Error('The private cycle was split');
}

export function fraction(v) {
  return v / 10;
}
