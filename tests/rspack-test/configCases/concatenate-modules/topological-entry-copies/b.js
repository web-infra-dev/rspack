import { next } from './mid';

it('uses an independent counter in b', () => {
  expect(next()).toBe(1);
});
