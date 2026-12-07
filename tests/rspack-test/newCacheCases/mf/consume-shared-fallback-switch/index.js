it('should rebuild ConsumeSharedModule when fallback alias switches', async () => {
  const mod = await import('shared-pkg');
  expect(mod.default).toBe('shared');
  if (COMPILER_INDEX < 2) await NEXT_START();
});
