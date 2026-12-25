import { rate } from './rate';
import { other } from './other';

// Both paths to rate have the same owner after splitting the outer cycle.
export function total(v) {
  return v + (rate(v) + other(v)) / 2;
}
