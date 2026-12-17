import { rs } from '@rstest/core';

function record(label) {
  (globalThis.__multiDeclOrder ??= []).push(label);
  return label;
}

record('body');

const first = rs.hoisted(() => 'first'),
  second = rs.hoisted(() => 'second');

const plain = record('plain'),
  afterPlain = rs.hoisted(() => 'afterPlain');

const mockedFoo = rs.requireMock('./src/foo'),
  baz = require('./src/baz');

it('hoists multi-declarator rs.hoisted calls and keeps sibling declarators intact', () => {
  expect(first).toBe('first');
  expect(second).toBe('second');
  expect(plain).toBe('plain');
  expect(afterPlain).toBe('afterPlain');
  expect(globalThis.__multiDeclOrder).toEqual(['plain', 'body']);
  expect(mockedFoo.value).toBe('mocked_foo');
  expect(baz.value).toBe('baz');
  delete globalThis.__multiDeclOrder;
});
