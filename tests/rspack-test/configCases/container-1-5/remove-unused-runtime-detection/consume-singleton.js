it('should retain federation runtime for non-worker singleton shared entry', async () => {
  expect(__webpack_require__.federation).toBeDefined();
  const mod = await import('shared-singleton');
  expect(mod.default).toBe('singleton-shared-value');
});
