it('should load split css module chunks and preserve exports', async () => {
  const [p1, p2] = await Promise.all([
    import(/* webpackChunkName: "page1" */ './page1'),
    import(/* webpackChunkName: "page2" */ './page2'),
  ]);
  expect(typeof p1.classes.shared).toBe('string');
  expect(p1.classes.shared.length).toBeGreaterThan(0);
  expect(p1.classes.shared).toBe(p2.classes.shared);
  expect(typeof p1.classes.local).toBe('string');
  expect(p1.classes.local.length).toBeGreaterThan(0);
  expect(typeof p2.classes.local).toBe('string');
  expect(p2.classes.local.length).toBeGreaterThan(0);
});
