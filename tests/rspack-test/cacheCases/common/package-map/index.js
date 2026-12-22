import dep from 'dep';

it('should pick up package map changes across restarts', async () => {
  // Only the second restart changes the mapping.
  expect(dep).toBe(COMPILER_INDEX === 2 ? 'dep@2.0.0' : 'dep@1.0.0');
  if (COMPILER_INDEX < 2) await NEXT_START();
});
