import { count, inc } from './counter';
export function left() {
  inc();
  return count;
}
