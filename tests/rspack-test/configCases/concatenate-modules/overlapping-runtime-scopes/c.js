it('initializes a private copy in runtime c', async () => {
  const local = await import(/* webpackChunkName: "local" */ './read?local');
  expect(local.read()).toBe(1);
});
