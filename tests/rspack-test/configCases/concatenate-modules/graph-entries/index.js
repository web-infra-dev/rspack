it('shares a factory while preserving evaluation order and live exports', async () => {
  globalThis.graphLog = [];
  // Both pages access a directly, but parent evaluates marker before a.
  const expected = ['marker', 'a', 'parent', 'b', 'before', 'middle', 'after'];
  const x = await import('./x');
  expect(globalThis.graphLog).toEqual(expected);
  expect(x.read()).toEqual([0, 42]);
  x.increment();
  const y = await import('./y');
  await import('./z');
  expect(x.url).toMatch(/\.txt$/);
  expect(y.url).toBe(x.url);
  expect(y.read()).toEqual([1, 42]);
  expect(globalThis.graphLog).toEqual(expected);
  delete globalThis.graphLog;
});
