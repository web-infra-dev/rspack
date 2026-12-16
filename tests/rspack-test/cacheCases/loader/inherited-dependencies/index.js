import inherited from './input.js';

it('includes inherited context and missing dependencies in the loader etag', async () => {
  expect(inherited.contexts).toEqual([
    COMPILER_INDEX < 2 ? 'ctx-one' : 'ctx-two',
  ]);
  expect(inherited.missing).toEqual([
    COMPILER_INDEX < 3 ? 'miss-one.txt' : 'miss-two.txt',
  ]);
  if (COMPILER_INDEX < 3) await NEXT_START();
});
