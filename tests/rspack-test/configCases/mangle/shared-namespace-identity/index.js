it('shares the same namespace between async importers', async () => {
  const { readFirst, readAlias } = await import('./first');
  const { readSecond } = await import('./second');

  const first = readFirst();
  const second = readSecond();
  expect(readAlias()).toBe(first);
  expect(second).toBe(first);
  expect(Object.keys(second).sort()).toEqual(['increment', 'visibleValue']);
  first.increment();
  expect(second.visibleValue).toBe(2);
});
