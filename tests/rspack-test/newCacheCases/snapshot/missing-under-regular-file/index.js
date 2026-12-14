import value from './input';

it('should treat paths under a regular file as missing', async () => {
  expect(value).toBe(COMPILER_INDEX === 2 ? 'present' : 'missing');
  if (COMPILER_INDEX < 3) await NEXT_START();
});
