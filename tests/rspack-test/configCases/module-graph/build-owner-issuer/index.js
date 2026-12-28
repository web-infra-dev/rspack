it('uses the same shared modules for both issuers', () => {
  expect(require('./a.js')).toEqual(require('./b.js'));
});
