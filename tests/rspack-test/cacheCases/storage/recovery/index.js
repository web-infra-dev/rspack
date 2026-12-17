import value from './a';

it('should recover persistent cache automatically from open failures', async () => {
  expect(value).toBe(1);
  if (COMPILER_INDEX < 5) {
    await NEXT_START();
  }
});
