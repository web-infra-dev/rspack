it('should deduplicate inline and rule-matched imports deterministically', () => {
  expect(require('!./my-loader.cjs!./target.js')).toBe('transformed');
  expect(require('./target.js')).toBe('transformed');
  expect(require('!!./my-loader.cjs!./pre-loader.cjs!./target-multi.js')).toBe(
    'pre:transformed',
  );
  expect(require('!./my-loader.cjs!./target-multi.js')).toBe('pre:transformed');
});
