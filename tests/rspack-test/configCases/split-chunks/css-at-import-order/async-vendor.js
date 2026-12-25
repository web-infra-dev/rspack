it('should load async vendor css chunk', async () => {
  const mod = await import(
    /* webpackChunkName: "pageA" */ './page-vendor.js'
  );
  expect(mod.pageA).toBe('ui-lib');
});
