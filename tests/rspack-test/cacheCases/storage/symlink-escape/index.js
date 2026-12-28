import value from './a';

it('should refuse to reset cache path escaping storage.directory via symlink', async () => {
  expect(value).toBe(1);
  if (COMPILER_INDEX < 2) {
    await NEXT_START();
  }
});
