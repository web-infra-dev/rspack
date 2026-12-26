it('should keep small sandwiched css inlined without extra bisection chunk', async () => {
  const [a, b] = await Promise.all([
    import(/* webpackChunkName: "pageA" */ './page-small-sandwich-a.js'),
    import(/* webpackChunkName: "pageB" */ './page-small-b.js'),
  ]);
  expect(a.pageA).toBe('pageA-small-sandwich');
  expect(b.pageB).toBe('pageB-small');
});
