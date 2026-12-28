it('should update eval devtool sourceURL when userRequest changes across watch rebuilds', () => {
  expect(require('!./my-loader.cjs!./target.js')).toBe('transformed');
});
