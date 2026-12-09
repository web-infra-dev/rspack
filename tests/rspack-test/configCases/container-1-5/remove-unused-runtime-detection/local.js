it('should omit federation runtime for local entry even with global runtimePlugins', () => {
  expect(__webpack_require__.federation).toBeUndefined();
});
