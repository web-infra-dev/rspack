export function activate() {
  globalThis.__onLazyClient?.('B');
  return () => {};
}
