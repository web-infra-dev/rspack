import { end } from './end';

export function middle(n) {
  return n === 0 ? 'B' : 'B' + end(n - 1);
}
