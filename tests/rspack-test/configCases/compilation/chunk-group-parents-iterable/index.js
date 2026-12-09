it('should load the shared async chunk', async () => {
  const { value } = await import(/* webpackChunkName: 'shared' */ './shared');
  expect(value).toBe('shared');
});
