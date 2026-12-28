it('should update eval devtool sourceURL when userRequest changes across watch rebuilds', () => {
  expect(require('./target.js')).toBe('transformed');
});
