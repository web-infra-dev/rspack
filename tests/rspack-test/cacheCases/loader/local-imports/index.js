import value from './input.js';

it('tracks direct and cyclic loader imports but ignores the project package version', async () => {
  expect(value.helper).toContain(
    COMPILER_INDEX < 4 ? 'helper-v1' : 'helper-v2',
  );
  expect(value.cycle).toContain(COMPILER_INDEX < 5 ? 'cycle-v1' : 'cycle-v2');
  if (COMPILER_INDEX < 5) await NEXT_START();
});
