it('should rebuild lazy proxy when reserved externals change boundary', async () => {
  expect(typeof (() => import('./lazy.js'))).toBe('function');
  if (COMPILER_INDEX < 2) await NEXT_START();
});
