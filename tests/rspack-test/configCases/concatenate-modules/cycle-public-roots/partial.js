import { start } from './start';

const { read } = require('./reader');

it('keeps both public members and groups the private part of a cycle', () => {
  expect(start(3)).toBe('ABCA');
  expect(read(3)).toBe('BCAB');
});
