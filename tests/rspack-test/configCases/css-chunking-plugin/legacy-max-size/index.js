it('should load maxSize-split css chunks and keep module exports', async () => {
  const mod = await import(/* webpackChunkName: "page" */ './page');
  expect(mod.a).toBeTruthy();
  expect(mod.b).toBeTruthy();
  expect(mod.c).toBeTruthy();
});
