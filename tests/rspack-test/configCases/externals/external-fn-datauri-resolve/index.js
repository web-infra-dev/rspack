import value from 'data:text/javascript,import%20v%20from%20%22.%2Ftarget.js%22%3Bexport%20default%20v%3B';

it('should resolve relative imports inside data: modules via externals getResolve', () => {
  expect(value).toBe('resolved-from-compiler-context');
});
