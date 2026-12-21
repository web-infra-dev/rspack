it('should downgrade non-singleton fallback shared entry without federation runtime', async () => {
  expect(__webpack_require__.federation).toBeUndefined();
  const mod = await import('shared-fallback');
  expect(mod.default).toBe('fallback-shared-value');
});
