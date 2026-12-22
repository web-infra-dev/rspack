import { count, inc } from './counter';
export function right() {
  inc();
  return count;
}
