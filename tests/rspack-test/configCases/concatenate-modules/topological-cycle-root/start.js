import { middle } from './middle';

export function start(n) {
  return n === 0 ? 'A' : 'A' + middle(n - 1);
}
