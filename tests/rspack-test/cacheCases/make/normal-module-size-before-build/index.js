import value from './dep.js';

it('should not cache placeholder size before build completes', async () => {
  expect(value.length).toBe(200);
  if (COMPILER_INDEX < 1) await NEXT_START();
});
