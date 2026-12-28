it('should preserve importModule errors when userRequest updates across watch rebuilds', () => {
  expect(require('!./my-loader.cjs!./target.js')).toBe('transformed');
});
