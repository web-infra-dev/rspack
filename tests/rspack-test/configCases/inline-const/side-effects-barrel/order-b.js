const snapshot = (globalThis[BUNDLE_KEY] ??= {}).orderReady;
export const ORDER_B = 2;
export function orderB() {
  return snapshot;
}
