it('should load all chunks', async () => {
  const [m1, m2, m3, m4] = await Promise.all([
    import(/* webpackChunkName: "nc1" */ './nc1'),
    import(/* webpackChunkName: "nc2" */ './nc2'),
    import(/* webpackChunkName: "c2" */ './c2'),
    import(/* webpackChunkName: "c1" */ './c1'),
  ]);
  expect(m1.name).toBe('nc1');
  expect(m2.name).toBe('nc2');
  expect(m3.name).toBe('c2');
  expect(m4.name).toBe('c1');
});
