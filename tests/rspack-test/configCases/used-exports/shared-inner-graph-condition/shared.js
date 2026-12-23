import * as leaf from './leaf';
import { a, b, c, d, offset, unreachable } from './leaf';

export function first() {
  const value = a() + offset + b();
  if ('missing' in leaf) return unreachable();
  return value;
}

export function second() {
  return c() + offset + d();
}
