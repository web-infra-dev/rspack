import { next } from './mid';

it('uses the counter in a', () => {
  expect([next(), next()]).toEqual([1, 2]);
});
