it('should rebuild ProvideSharedModule when eager switches', async () => {
  await __webpack_init_sharing__('default');
  const provider = __webpack_share_scopes__.default['shared-pkg']['1.0.0'];
  expect(Boolean(provider.eager)).toBe(COMPILER_INDEX === 2);
  const factory = await provider.get();
  expect(factory().default).toBe('shared');
  if (COMPILER_INDEX < 3) await NEXT_START();
});
