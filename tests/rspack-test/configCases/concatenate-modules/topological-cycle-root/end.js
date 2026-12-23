import { start } from './start';

export function end(n) {
  return n === 0 ? 'C' : 'C' + start(n - 1);
}
