it('keeps the first module when two module types share an identifier', () => {
  const ignored = require('ignored');
  expect(require('./normal.js')).toBe(ignored);
  expect(ignored).toEqual({});
});
