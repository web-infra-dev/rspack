import { rs } from '@rstest/core';
import { rstest } from './reexport-rstest';

function record(label) {
  (record.order ??= []).push(label);
  return label;
}

record('body');

const first = rs.hoisted(() => ({ label: 'first', fn: rs.fn() })),
  second = rstest.hoisted(() => ({ label: 'second', fn: rstest.fn() }));

const plain = record('plain'),
  afterPlain = rs.hoisted(() => 'afterPlain');

const mockedFoo = rs.requireMock('./src/foo'),
  baz = require('./src/baz');

it('hoists multi-declarator rs.hoisted calls and keeps sibling declarators intact', () => {
  expect(first.label).toBe('first');
  expect(typeof first.fn).toBe('function');
  expect(second.label).toBe('second');
  expect(typeof second.fn).toBe('function');
  expect(plain).toBe('plain');
  expect(afterPlain).toBe('afterPlain');
  expect(record.order).toEqual(['plain', 'body']);
  expect(mockedFoo.value).toBe('mocked_foo');
  expect(baz.value).toBe('baz');
});
