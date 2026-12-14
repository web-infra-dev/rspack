it('should reuse modules with Windows paths in resource queries and fragments', async () => {
  expect(require('./value.js?C:\\fixtures\\normal')).toBe('value');
  expect(require('./value.js#C:\\fixtures\\normal')).toBe('value');
  if (COMPILER_INDEX === 0) await NEXT_START();
});
