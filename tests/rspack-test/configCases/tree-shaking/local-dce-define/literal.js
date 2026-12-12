import { run as marker } from './eval';
export function loadLiteral() {
  function unused() { return import('./missing-unused'); }
  if (!OPTIONS.enabled) return import('./missing-branch');
  return import(LAZY_PATH);
}

export const values = [TEXT, COUNT, FLAG, EMPTY, typeof COUNT, typeof EMPTY];
export const mode = process.env.NODE_ENV;

export const located = process.env.NODE_ENV + marker();
export function callValue() { return OPTIONS.enabled(); }
