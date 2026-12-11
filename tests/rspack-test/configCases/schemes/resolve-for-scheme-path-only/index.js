it('should treat unresolved scheme resource as unhandled when only path is updated', () => {
  expect(() => require('fixture:payload')).toThrow(/Unhandled scheme/);
});
