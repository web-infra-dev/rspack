import './init';

it('emits the original graph after the experiments', async () => {
  expect(globalThis.initialized).toBe(true);
  const [a, b] = await Promise.all([import('./a'), import('./b')]);
  expect(a.default + b.default).toBe(3);
});
