const shared = require('./shared');

it('keeps shared, cyclic and async dependencies when building in parallel', async () => {
  expect(shared.value).toBe(42);
  expect((await import('./other')).default).toBe(84);
});
