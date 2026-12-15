import value from './input.js';

it('uses package versions for managed loaders and file hashes for unmanaged loaders', async () => {
  expect(value.version).toBe(COMPILER_INDEX < 2 ? '1.0.0' : '1.0.1');
  // A managed entry edit alone must keep the cached output.
  if (COMPILER_INDEX < 4) expect(value.tag).toBe('v1');
  if (COMPILER_INDEX < 6) await NEXT_START();
});
