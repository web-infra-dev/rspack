import { even } from './even';
const { read } = require('./right');

it('keeps even as the only public root of the cycle', () => {
  expect(even(3)).toBe(false);
  expect(read()).toBe(true);
});
