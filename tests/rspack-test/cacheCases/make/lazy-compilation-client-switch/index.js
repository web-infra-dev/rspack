it('should rebuild lazy proxy when client switches', async () => {
  const client = await new Promise((resolve) => {
    globalThis.__onLazyClient = resolve;
    void import('./lazy.js');
  });
  expect(client).toBe(COMPILER_INDEX < 2 ? 'A' : 'B');
  if (COMPILER_INDEX < 2) await NEXT_START();
});
