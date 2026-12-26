it('should extract small prefix-shared css without bisection', async () => {
  const [a, b] = await Promise.all([
    import(/* webpackChunkName: "pageA" */ './page-prefix-small-a.js'),
    import(/* webpackChunkName: "pageB" */ './page-small-b.js'),
  ]);
  expect(a.pageA).toBe('pageA-prefix-small');
  expect(b.pageB).toBe('pageB-small');
});
