it('should load async shared css chunks', async () => {
  const [a, b] = await Promise.all([
    import(/* webpackChunkName: "pageA" */ './page-local-a.js'),
    import(/* webpackChunkName: "pageB" */ './page-local-b.js'),
  ]);
  expect(a.pageA).toBe('pageA');
  expect(b.pageB).toBe('pageB');
});
