import { next } from './mid';

it('uses the counter in the local copy of mid', () => {
  expect(next()).toBe(1);
});
