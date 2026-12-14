export function activate() {
  globalThis.__onLazyClient?.('A');
  return () => {};
}
