it('should omit uncloneable buildInfo fields with a warning in parallel workers', () => {
  expect(require('./lib.js')).toBe('lib');
});
