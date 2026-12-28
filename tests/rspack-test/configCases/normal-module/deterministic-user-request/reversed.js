it('should produce the same result when plain import comes first', () => {
  expect(require('./target.js')).toBe('transformed');
  expect(require('!./my-loader.cjs!./target.js')).toBe('transformed');
  expect(require('!./my-loader.cjs!./target-multi.js')).toBe('pre:transformed');
  expect(require('!!./my-loader.cjs!./pre-loader.cjs!./target-multi.js')).toBe(
    'pre:transformed',
  );
});
