import { tax } from './tax';

export function price(v) {
  return v + tax(v);
}

export function sale(v) {
  return v - tax(v);
}

export const sample = require('./tax').tax(10);
