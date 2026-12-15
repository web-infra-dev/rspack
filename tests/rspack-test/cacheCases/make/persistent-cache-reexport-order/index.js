import * as namespace from './barrel.js';

it('preserves export-star exclusions and the full hash after a warm start', async () => {
  expect(namespace.item05).toBe('item05');
  expect(namespace.viaStar).toBe('known');
  expect(namespace.dynamicOnly).toBe('dynamic');
  expect(Object.hasOwn(namespace, 'default')).toBe(false);
  expect(__webpack_hash__).toBe(__STATS__.hash);
  // Both steps of known.js are identical, so the restart has no source changes.
  if (COMPILER_INDEX === 0) await NEXT_START();
});
