it('shares the counter between the left and shared chunks', async () => {
  const left = await import(/* webpackChunkName: "left" */ './read?left');
  const shared = await import(/* webpackChunkName: "shared" */ './read?shared');
  expect(left.read()).toBe(1);
  expect(shared.read()).toBe(2);
});
