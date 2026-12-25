import * as ns from './barrel';
import { next } from './mid';

// This second consumer keeps the empty module outside the barrel's group.
require('./consumer');

it('keeps the local import valid when the barrel needs its wrapper', () => {
  expect(Object.keys(ns)).toEqual(['value']);
  expect(next()).toBe(1);
});
