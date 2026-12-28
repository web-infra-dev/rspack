it('should track canonical userRequest across watch rebuilds', () => {
  expect(require('!./my-loader.cjs!./target.js')).toBe('transformed');
  expect(require('./target.js')).toBe('transformed');
});
