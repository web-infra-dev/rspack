it('shares the counter in the opposite load order in runtime b', async () => {
  const shared = await import(/* webpackChunkName: "shared" */ './read?shared');
  const right = await import(/* webpackChunkName: "right" */ './read?right');
  expect(shared.read()).toBe(1);
  expect(right.read()).toBe(2);
});
