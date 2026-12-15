import value from './input.js';

it('uses package versions for managed loaders and file hashes for unmanaged loaders', async () => {
  expect(value.version).toBe(COMPILER_INDEX < 2 ? '1.0.0' : '1.0.1');
  // The edit at step 3 takes effect only when the package becomes unmanaged.
  const tags = ['v1', 'v1', 'v1', 'v1', 'v2', 'v2', 'v3'];
  expect(value.tag).toBe(tags[COMPILER_INDEX]);
  if (COMPILER_INDEX + 1 < tags.length) await NEXT_START();
});
