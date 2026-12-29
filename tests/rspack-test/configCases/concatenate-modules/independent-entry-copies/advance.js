import { read } from './cycle';
import { step } from './step';

export function advance(n) {
  return n ? read(n - 1) : step();
}
