it('loads an async chunk after restarting optimization', async () => {
  const { value } = await import('./async');
  expect(value).toBe(42);
});
