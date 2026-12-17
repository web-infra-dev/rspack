const first = require('shared');
const original = require('rewrite');
const child = require('./child');

it('keeps issuer rules and factory hooks independent for repeated requests', () => {
  expect(first).toBe(42);
  expect(child.shared).toContain('module.exports = 42');
  expect(original).toBe(42);
  expect(child.rewritten).toBe(99);
  expect(child.leaf).toBe(42);
});
