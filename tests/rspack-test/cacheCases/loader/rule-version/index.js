import value from './input.js';

it('invalidates loader entries by rule cache version', async () => {
  expect(value).toBe(1);
  if (COMPILER_INDEX < 5) await NEXT_START();
});
